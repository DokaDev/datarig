//! What the config file has that this version does not know, on the screen: the line on top of the
//! explorer, the marks, the list (`:unknown`) and the settings screen. All of it only tells.

use crate::common;
use common::*;
use datarig_core::paths::Paths;
use datarig_core::secret::MemoryStore;
use datarig_i18n::Lang;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{Focus, NodeState, Startup};
use ratatui::crossterm::event::{KeyCode, MouseEventKind};
use std::path::PathBuf;
use std::sync::Arc;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-unknown-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const FILE: &str = r#"version = 2
icons = "sometimes"

[policy.prod]
read_only = true
mask = ["hunter-mask"]

[tunnels.hop]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c11"
host = "hop"
user = "u"
auth = "agent"
certificate = "hunter-certificate"

[startup.mine]
dbms = "postgres"
sql = ["SET work_mem = '64MB'"]
when = "hunter-when"

[ui.grid2]
wide = "hunter-wide"

[secrets]
vault = "hunter-vault"
"#;

/// `FILE` with a connection for each way to be closed, and one that is not.
fn file() -> String {
    let c = |n: u8, name: &str, more: &str| {
        format!(
            "\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c0{n}\"\nname = \"{name}\"\ndriver = \"postgres\"\n\
             host = \"h\"\nport = 5432\nuser = \"u\"\ndatabase = \"d\"\n{more}"
        )
    };
    [
        FILE.to_string(),
        c(1, "guarded", "policy = \"prod\"\n"),
        c(2, "open", ""),
        c(3, "shut", "proxy = \"hunter-proxy\"\n"),
        c(4, "via-hop", "tunnel = \"hop\"\n"),
        c(5, "started", "startup = \"mine\"\n"),
    ]
    .concat()
}

fn app_in(tag: &str, text: &str, lang: Lang) -> (Scratch, Harness) {
    let dir = Scratch::new(tag);
    let h = launch(&dir, text, lang, Startup::Normal);
    (dir, h)
}

/// The app as the binary starts it, in `dir`.
fn launch(dir: &Scratch, text: &str, lang: Lang, startup: Startup) -> Harness {
    let path = dir.0.join("config.toml");
    std::fs::write(&path, text).unwrap();
    let (mut cfg, error) = datarig_core::config::load(Some(path));
    assert!(error.is_none(), "{error:?}");
    // On the pinned screens the file has the same path on every machine.
    if dir.0.to_string_lossy().contains("-screens-") {
        cfg.path = Some("~/.config/datarig/config.toml".into());
    }
    let (mut app, clock) = new_app_with_clock(&cfg, lang);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone());
    app.set_paths(Paths { data: Some(dir.0.join("data")), state: Some(dir.0.join("state")) });
    let driver = FakeDriver::default();
    let h = Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock };
    let mut h = h.with_fake_driver();
    h.app.launch(startup);
    h.app.environments_expanded = true;
    h.app.tunnels_expanded = true;
    h.app.sessions_expanded = true;
    h
}

fn app(tag: &str, text: &str) -> (Scratch, Harness) {
    app_in(tag, text, Lang::En)
}

fn line_of(h: &Harness, name: &str) -> String {
    let rows = h.app.explorer_rows();
    let row = rows.iter().map(|r| h.app.explorer_line_text(r)).find(|t| t.contains(name));
    row.unwrap_or_else(|| panic!("no row {name}"))
}

/// The row of connection `name`.
fn connection(h: &Harness, name: &str) -> String {
    let id = h.app.profiles.iter().find(|p| p.name == name).unwrap().id;
    let rows = h.app.explorer_rows();
    h.app.explorer_line_text(rows.iter().find(|r| r.kind == RowKind::Profile(id)).unwrap())
}

#[test]
fn the_line_on_top_stays_there_and_opens_the_list() {
    // More connections than lines.
    let more = (10..40).map(|n| {
        format!("\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c{n}\"\nname = \"c{n}\"\ndriver = \"postgres\"\n")
    });
    let (_dir, mut h) = app("line", &format!("{}{}", file(), more.collect::<String>()));
    h.app.focus = Focus::Tree;
    let rows = h.app.explorer_rows();
    assert_eq!(rows[1].kind, RowKind::Unread);
    assert!(h.app.explorer_line_text(&rows[1]).contains("! 7 unknown settings"));
    // At the end of a list longer than the screen it is still the second line.
    h.app.explorer.select(&rows, rows.len() - 1);
    let screen = h.screen(80, 24);
    assert!(screen.lines().nth(2).unwrap().contains("7 unknown settings"), "{screen}");
    // Up from "Connections" goes to it.
    h.app.explorer.select(&rows, 2);
    h.keys("k");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Unread));
    h.key(KeyCode::Esc);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(h.app.explorer.cursor(), &RowKind::Unread, "back where it was");
    // Nothing unknown, no line.
    let (_dir, h) = app("no-line", "version = 2\n");
    assert!(h.app.explorer_rows().iter().all(|r| r.kind != RowKind::Unread));
}

/// By a sign and in words, not by the color alone; the name of the item comes first.
#[test]
fn what_stays_closed_is_marked_with_what_closes_it() {
    let (_dir, h) = app("marks", &file());
    for (name, why) in [("guarded", "prod"), ("shut", "proxy"), ("via-hop", "hop"), ("started", "mine")] {
        let line = line_of(&h, name);
        assert!(line.contains("! ") && !line.contains('○') && !line.contains('✕'), "{line}");
        assert!(line.find(name).unwrap() < line.rfind(why).unwrap(), "{line}");
    }
    assert!(connection(&h, "open").contains('○') && !connection(&h, "open").contains('!'));
    for (item, why) in [("prod  ", "mask"), ("hop  ", "certificate"), ("mine  ", "when")] {
        let line = line_of(&h, &format!("! {item}"));
        assert!(line.contains(why), "{line}");
    }
}

/// Where there is no room for both, the name stays.
#[test]
fn a_long_name_is_kept_before_the_reason() {
    let (_dir, mut h) = app("long", &file().replace("\"shut\"", "\"shut-orders-eu\""));
    let screen = h.screen(80, 24);
    assert!(screen.contains("! ") && screen.contains("shut-order"), "{screen}");
}

#[test]
fn enter_on_a_closed_connection_says_why_and_changes_nothing_else() {
    let (dir, mut h) = app("enter", &file());
    let before = std::fs::read_to_string(dir.0.join("config.toml")).unwrap();
    for (name, key) in [("guarded", "policy.prod.mask"), ("shut", "connections.proxy"), ("via-hop", "tunnels.hop")] {
        h.explore(name);
        let at = h.app.explorer.cursor().clone();
        h.key(KeyCode::Enter);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Unread), "{name}");
        let screen = h.screen(120, 40);
        // The selected one is told in full below the list.
        let below = screen.lines().skip_while(|l| !l.contains("───────┤") && !l.contains("│───")).collect::<String>();
        assert!(below.contains(key), "{name}: {screen}");
        h.key(KeyCode::Esc);
        assert_eq!((h.overlay_kind(), h.app.explorer.cursor()), (None, &at), "{name}: back where it was");
        assert_eq!(h.app.focus, Focus::Tree);
        let id = h.app.profiles.iter().find(|p| p.name == name).unwrap().id;
        assert_ne!(h.app.conns.state(id), NodeState::Connected);
        assert!(line_of(&h, name).contains("! "), "{name}: no failed attempt");
    }
    assert!(h.driver.sessions.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(dir.0.join("config.toml")).unwrap(), before);
    // One that is not closed connects, and opens no list.
    h.explore("open");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
}

/// No key of the list does anything but go through it and close it.
#[test]
fn the_list_only_tells() {
    let (dir, mut h) = app("reads", &file());
    let before = std::fs::read_to_string(dir.0.join("config.toml")).unwrap();
    h.command("unknown");
    for c in ('!'..='~').filter(|c| *c != 'q') {
        h.key(KeyCode::Char(c));
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Unread), "{c}");
        assert_eq!(h.app.unread.len(), 7, "{c}");
    }
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert!(h.driver.sessions.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(dir.0.join("config.toml")).unwrap(), before);
    // The wheel selects.
    h.command("unknown");
    h.draw(80, 24);
    h.mouse(MouseEventKind::ScrollDown, 40, 12);
    assert_eq!(h.app.overlays.unread().unwrap().selected, 1);
    // With nothing to list it is said.
    let known = "version = 2\n\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02\"\nname = \"open\"\ndriver = \"postgres\"\n";
    let (_dir, mut h) = app("nothing", known);
    h.command("unknown");
    assert_eq!(h.overlay_kind(), None);
    assert!(h.screen(120, 24).contains("knows every setting"), "{}", h.screen(120, 24));
}

/// Neither way is taken for the right one: this version cannot know.
#[test]
fn the_list_names_both_ways_out() {
    let (_dir, mut h) = app("ways", &file());
    h.command("unknown");
    let words = h.screen(120, 40).split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(words.contains("If a newer datarig wrote it, update this one."), "{words}");
    assert!(words.contains("If it is misspelt, correct that line."), "{words}");
}

/// A value can be a password. Only that of a display setting that is known here is shown.
#[test]
fn no_value_is_shown_or_logged() {
    let (dir, mut h) = app("values", &file());
    let hidden = |text: &str, wher: &str| assert!(!text.contains("hunter"), "{wher}: {text}");
    hidden(&h.screen(200, 60), "the start");
    h.command("unknown");
    for i in 0..7 {
        hidden(&h.screen(200, 60), &format!("the list, {i}"));
        h.keys("j");
    }
    assert!(h.screen(200, 60).contains("“sometimes” is not understood"));
    h.key(KeyCode::Esc);
    for name in ["guarded", "shut", "via-hop", "started"] {
        h.command(&format!("conn {name}"));
        hidden(&h.screen(200, 60), name);
    }
    h.command("settings");
    hidden(&h.screen(200, 60), "the settings");
    let log = std::fs::read_to_string(dir.0.join("state").join("errors.log")).unwrap();
    hidden(&log, "errors.log");
    for key in ["policy.prod.mask", "connections.proxy", "secrets.vault", "ui.grid2", "icons"] {
        assert!(log.contains(key), "{key}: {log}");
    }
    hidden(&format!("{:?}", h.app.unread), "what is kept of them");
}

/// A key is any text of the file.
#[test]
fn a_key_with_control_characters_does_not_reach_the_terminal() {
    let text = "version = 2\n\n[ui]\n\"a\\u001b[31mb\\nc\" = 1\n";
    let (_dir, mut h) = app("control", text);
    h.command("unknown");
    let screen = h.screen(120, 30);
    assert!(!screen.contains('\u{1b}') && screen.contains("[31mb↵c"), "{screen}");
}

/// The key is the same in every connection, so the name stands beside it.
#[test]
fn a_wrong_color_is_told_with_its_connection() {
    for (setting, wrong) in [("color", "\"hunter-c\""), ("icon", "7"), ("folder", "[1]")] {
        let text = file().replace("name = \"open\"\n", &format!("name = \"open\"\n{setting} = {wrong}\n"));
        let (_dir, mut h) = app(&format!("wrong-{setting}"), &text);
        assert!(connection(&h, "open").contains('○'), "{setting}: it opens");
        h.command("unknown");
        h.keys("G");
        let mut found = false;
        for _ in 0..8 {
            let screen = h.screen(160, 60);
            assert!(!screen.contains("hunter"), "{setting}: {screen}");
            assert!(screen.contains("open: value not understood"), "{setting}: {screen}");
            found |= screen.contains(&format!("“connections.{setting}” of open"));
            h.keys("k");
        }
        assert!(found, "{setting}: in full");
    }
}

/// One message for all of them, as a connect clears the messages of the start; the line stays.
#[test]
fn the_start_says_it_once() {
    let said =
        |h: &Harness| -> Vec<String> { h.app.notices.iter().map(|n| n.render(&h.app.i18n).to_string()).collect() };
    let (_dir, h) = app("once", &file());
    let all = said(&h);
    let of: Vec<&String> = all.iter().filter(|n| n.contains("config file")).collect();
    assert_eq!(of.len(), 1, "{all:#?}");
    assert!(of[0].contains("does not know 7 settings") && of[0].contains("4 connections stay closed"), "{of:?}");
    // Alone it is said in full.
    let (_dir, h) = app("alone", "version = 2\n\n[ui.grid2]\nwide = 1\n");
    assert!(said(&h).iter().any(|n| n.contains("“ui.grid2” on line 3")), "{:?}", said(&h));
}

/// What closes every connection is said once, and not at each of them.
#[test]
fn a_name_that_may_be_anything_closes_all() {
    let (_dir, mut h) = app("all", &format!("{}\n[polcy.default]\nread_only = true\n", file()));
    assert!(line_of(&h, "No connection opens").contains('!'));
    let open = connection(&h, "open");
    assert!(open.contains("! ") && open.trim_end().ends_with("open"), "{open}");
    h.explore("open");
    h.key(KeyCode::Enter);
    assert!(h.screen(120, 40).contains("every connection"), "{}", h.screen(120, 40));
}

#[test]
fn the_settings_name_the_value_that_is_not_understood() {
    let (_dir, mut h) = app("settings", &file());
    h.command("settings");
    let screen = h.screen(160, 60);
    let row = |what: &str| screen.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("{what}: {screen}"));
    assert!(row("Nerd Font icons").contains("! “sometimes” in the file is not"), "{screen}");
    assert!(row("Password storage").contains("! no new password is stored"), "{screen}");
    assert!(!row("Check for updates").contains("not looked for"), "{screen}");
}

/// Marked where they are picked, too.
#[test]
fn the_pickers_mark_what_would_close_a_connection() {
    let (_dir, mut h) = app("pickers", &file());
    h.ctrl('o');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::QuickConnect));
    let screen = h.screen(120, 30);
    let row = screen.lines().find(|l| l.contains("guarded") && l.contains("prod")).unwrap_or_default().to_string();
    assert!(row.contains("! "), "{screen}");
}

/// Nothing was opened for `shut`, and it is said why.
fn refused(h: &mut Harness, door: &str) {
    h.settle();
    assert!(h.driver.sessions.lock().unwrap().is_empty(), "{door}: a session");
    let screen = h.screen(250, 40);
    assert!(screen.contains("shut stays closed") && screen.contains("connections.proxy"), "{door}: {screen}");
    let id = h.app.profiles.iter().find(|p| p.name == "shut").unwrap().id;
    assert_ne!(h.app.conns.state(id), NodeState::Connecting, "{door}: it is not waited for");
}

/// The tab of the last run comes back with its text; neither it nor a run in it opens the connection.
#[test]
fn a_restored_tab_of_a_closed_connection_opens_nothing() {
    let dir = Scratch::new("restored");
    let state = dir.0.join("state");
    std::fs::create_dir_all(state.join("consoles")).unwrap();
    let tab = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1";
    std::fs::write(state.join("consoles").join(format!("{tab}.sql")), "select 'kept'").unwrap();
    let ws = format!(
        "version = 3\nactive = 0\n[[tabs]]\nid = \"{tab}\"\nkind = \"console\"\nconsole = 1\n\
         profile = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03\"\ncursor = [0, 0]\ntop = 0\n"
    );
    std::fs::write(state.join("workspace.toml"), ws).unwrap();
    let mut h = launch(&dir, &file(), Lang::En, Startup::Normal);
    assert_eq!(h.app.tab().editor.text(), "select 'kept'");
    assert!(h.driver.sessions.lock().unwrap().is_empty());
    h.key(KeyCode::Tab);
    assert_eq!(h.app.focus, Focus::Editor);
    refused(&mut h, "its focus");
    h.ctrl('e');
    refused(&mut h, "a run in it");
    assert!(h.app.tab().exec.running.is_none(), "the run is not left waiting");
    assert_eq!(h.app.tab().editor.text(), "select 'kept'");
}

/// Every kind of tab that comes back on a connection that is refused at once, whatever the reason: its
/// body says why and goes on saying it. It is not left "Connecting…", and nothing goes to a server,
/// neither when it is asked for again, nor later, nor after another tab.
#[test]
fn no_tab_waits_for_a_connection_that_is_refused() {
    let reasons = [
        ("unknown", "proxy = \"x\"\n", "“connections.proxy”"),
        ("environment", "policy = \"gone\"\n", "“gone”"),
        ("tunnel", "tunnel = \"gone\"\n", "“gone”"),
    ];
    let kinds = [
        ("monitor", "", "r"),
        ("ddl", "object = \"relation\"\nschema = \"shop\"\nname = \"users\"\n", "r"),
        ("relations", "schema = \"shop\"\ntable = \"users\"\n", "r"),
        ("table", "schema = \"shop\"\ntable = \"users\"\n", ""),
    ];
    let mut wrong = Vec::new();
    for (reason, line, says) in reasons {
        for (kind, more, again) in kinds {
            let dir = Scratch::new(&format!("tab-{reason}-{kind}"));
            let state = dir.0.join("state");
            std::fs::create_dir_all(state.join("consoles")).unwrap();
            let id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03";
            let ws = format!(
                "version = 3\nactive = 1\n[[tabs]]\nid = \"aaaa\"\nkind = \"console\"\nconsole = 1\n\
                 [[tabs]]\nid = \"bbbb\"\nkind = \"{kind}\"\nprofile = \"{id}\"\n{more}"
            );
            std::fs::write(state.join("consoles").join("aaaa.sql"), "select 1").unwrap();
            std::fs::write(state.join("workspace.toml"), ws).unwrap();
            let config = format!(
                "version = 2\n\n[[connections]]\nid = \"{id}\"\nname = \"shut\"\ndriver = \"postgres\"\nhost = \"h\"\n\
                 port = 5432\nuser = \"u\"\ndatabase = \"d\"\n{line}"
            );
            let mut h = launch(&dir, &config, Lang::En, Startup::Normal);
            assert_eq!(h.app.tabs.len(), 2, "{kind}");
            let mut look = |h: &mut Harness, when: &str| {
                h.settle();
                let screen = h.screen(200, 40);
                // The body: neither the explorer nor the status bar.
                let body: String = screen.lines().take(39).filter_map(|l| l.get(l.find("││")? + 6..)).collect();
                let waits = ["Connecting…", "Reading the", "Opening the"].iter().any(|w| body.contains(w));
                let tells = ["loads it", "reads the DDL", "reads the relations"].iter().any(|w| body.contains(w));
                if waits || tells || !body.contains(says) {
                    wrong.push(format!("{kind}, {reason}, {when}: {body}"));
                }
                assert!(h.driver.sessions.lock().unwrap().is_empty(), "{kind}, {reason}, {when}");
            };
            // Before it is asked for as well: no key is named that would not load it.
            if kind != "monitor" {
                look(&mut h, "as it comes back");
            }
            // As a user goes there.
            h.key(KeyCode::Tab);
            match kind {
                // It is loaded when it is asked for.
                "table" => h.ctrl('e'),
                "monitor" => h.settle(),
                _ => h.keys("r"),
            }
            look(&mut h, "shown");
            match again {
                "" => h.ctrl('e'),
                key => h.keys(key),
            }
            look(&mut h, "asked again");
            h.advance(std::time::Duration::from_secs(120));
            look(&mut h, "two minutes later");
            h.keys("gT");
            h.settle();
            h.keys("gt");
            h.app.focus = Focus::Results;
            look(&mut h, "after another tab");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// A saved query, run on a closed connection that is picked for it, and opened again on that one.
#[test]
fn a_saved_query_and_the_connection_picker_open_nothing_closed() {
    let dir = Scratch::new("query");
    let query = datarig_core::scripts::ScriptStore::open(&dir.0.join("data")).file("daily.sql");
    std::fs::create_dir_all(query.parent().unwrap()).unwrap();
    std::fs::write(&query, "select 1").unwrap();
    let mut h = launch(&dir, &file(), Lang::En, Startup::Normal);
    h.command("e daily");
    assert_eq!(h.app.tab().script(), Some("daily.sql"));
    h.ctrl('e');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::QuickConnect), "it asks for a connection");
    h.type_text("shut");
    h.key(KeyCode::Enter);
    refused(&mut h, "picked for a run");
    assert!(h.app.tab().exec.running.is_none());
    h.ctrl('w');
    h.command("e daily");
    assert_eq!(h.app.tab().script(), Some("daily.sql"));
    assert!(h.driver.sessions.lock().unwrap().is_empty(), "opened on its connection");
    h.ctrl('e');
    refused(&mut h, "run on its connection");
}

#[test]
fn quick_connect_and_the_command_line_open_nothing_closed() {
    let (_dir, mut h) = app("quick", &file());
    h.ctrl('o');
    h.type_text("shut");
    h.key(KeyCode::Enter);
    refused(&mut h, "quick connect");
    let dir = Scratch::new("named");
    let mut h = launch(&dir, &file(), Lang::En, Startup::Profile("shut".into()));
    refused(&mut h, "datarig <profile>");
}

/// A list longer than the box says so, and every entry can be reached.
#[test]
fn the_list_says_what_is_out_of_view() {
    let (_dir, mut h) = app("more", &file());
    h.command("unknown");
    let screen = h.screen(80, 24);
    assert!(screen.contains("more line") || screen.contains("ui.grid2"), "{screen}");
    h.keys("G");
    assert!(h.screen(80, 24).contains("ui.grid2"), "{}", h.screen(80, 24));
}

#[test]
fn screens_of_what_is_not_known() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let tag = |s: &str| format!("{s}_en_80x24");
        let (_dir, mut h) = app_in(&format!("screens-{lang:?}"), &file(), lang);
        h.app.focus = Focus::Tree;
        assert_screen!(tag("unknown_start"), lang, h.draw(80, 24));
        h.explore("shut");
        h.key(KeyCode::Enter);
        assert_screen!(tag("unknown_list"), lang, h.draw(80, 24));
        h.key(KeyCode::Esc);
        h.command("settings");
        assert_screen!(tag("unknown_settings"), lang, h.draw(80, 24));
    }
}
