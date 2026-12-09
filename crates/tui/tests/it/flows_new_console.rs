//! A new console without a connection: `Ctrl+T`, `Space t n`, `:tabnew`, `:new` and the `+` right
//! after the last tab open a console on the explorer row's profile, else on the active tab's,
//! else on none. With no profile at all the same keys work from the welcome panel, and a run
//! there says how to add a connection. A console without a connection that holds text comes back
//! at the next start; a blank one does not. Real files go to temporary state and data folders.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::paths::Paths;
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::action::Action;
use datarig_tui::app::hover::PointerOn;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tips::STEPS;
use datarig_tui::app::{AUTOSAVE, Focus, Startup, TabKind};
use datarig_tui::widgets::tabbar::TabHit;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::path::PathBuf;
use std::sync::Arc;

struct Dirs(PathBuf);

impl Dirs {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("datarig-newtab-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data").join("scripts")).unwrap();
        std::fs::create_dir_all(root.join("state").join("consoles")).unwrap();
        Dirs(root)
    }

    fn paths(&self) -> Paths {
        Paths { data: Some(self.0.join("data")), state: Some(self.0.join("state")) }
    }

    fn console(&self, id: &str) -> PathBuf {
        self.0.join("state").join("consoles").join(format!("{id}.sql"))
    }

    /// A workspace of console tabs, each `(id, console number, profile, text)`; the last one is
    /// active.
    fn workspace(&self, tabs: &[(&str, u32, Option<&ConnectionConfig>, &str)]) {
        let mut toml = format!("version = 3\nactive = {}\n", tabs.len().saturating_sub(1));
        for (id, no, profile, text) in tabs {
            std::fs::write(self.console(id), text).unwrap();
            toml.push_str(&format!("[[tabs]]\nid = \"{id}\"\nkind = \"console\"\nconsole = {no}\n"));
            if let Some(p) = profile {
                toml.push_str(&format!("profile = \"{}\"\n", p.id));
            }
            toml.push_str("cursor = [0, 0]\ntop = 0\n");
        }
        std::fs::write(self.0.join("state").join("workspace.toml"), toml).unwrap();
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1";
const B: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa2";
const C: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa3";

/// The app as the binary starts it with `cfg`, on `dirs`, with the fake driver.
fn launch(cfg: &Config, dirs: &Dirs) -> Harness {
    launch_in(cfg, dirs, Lang::En)
}

/// [`launch`] in `lang`.
fn launch_in(cfg: &Config, dirs: &Dirs, lang: Lang) -> Harness {
    let (mut app, clock) = new_app_with_clock(cfg, lang);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone() as Arc<dyn SecretStore>);
    app.set_paths(dirs.paths());
    let driver = FakeDriver::default();
    let fake = driver.clone();
    app.set_drivers(Arc::new(move |name: &str| {
        matches!(name, "postgres").then(|| Arc::new(fake.clone()) as Arc<dyn datarig_core::driver::Driver>)
    }));
    app.launch(Startup::Normal);
    Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }
}

/// No connection profile at all: launched on the welcome panel (the new-profile form it opens
/// with is closed).
fn no_profiles(lang: Lang) -> Harness {
    let cfg = Config { connections: Vec::new(), ..Config::default() };
    let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal);
    if h.form_open() {
        h.key(KeyCode::Esc);
    }
    h
}

/// The tab bar's line at `w` x `hh`.
fn bar(h: &mut Harness, w: u16, hh: u16) -> String {
    let t = h.draw(w, hh);
    let r = h.app.layout.tab_bar;
    let buf = t.backend().buffer();
    let mut line = String::new();
    let mut x = r.x;
    while x < r.x + r.width {
        let sym = buf[(x, r.y)].symbol();
        line.push_str(sym);
        x += datarig_tui::text::width(sym).max(1) as u16;
    }
    line
}

/// The column of the `+` the tab bar draws at `w` x `hh`, if it draws one.
fn plus(h: &mut Harness, w: u16, hh: u16) -> Option<u16> {
    let t = h.draw(w, hh);
    let bar = h.app.layout.tab_bar;
    let buf = t.backend().buffer();
    (bar.x..bar.x + bar.width).find(|&x| buf[(x, bar.y)].symbol() == "+")
}

fn click(h: &mut Harness, x: u16, y: u16) {
    h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
}

/// The active tab: a console, on `profile`, holding `text`.
fn console_on(h: &Harness, profile: Option<&str>, text: &str) {
    let t = h.app.tab();
    let name = t.profile.and_then(|id| h.app.profile(id)).map(|p| p.name.clone());
    assert_eq!((t.kind, name.as_deref(), t.editor.text().as_str()), (TabKind::Console, profile, text));
}

#[test]
fn ctrl_t_space_t_n_and_tabnew_on_a_tab_without_a_connection_open_a_console_without_one() {
    let dirs = Dirs::new("unbound");
    let cfg = test_db_config();
    dirs.workspace(&[(A, 1, Some(&cfg.connections[0]), "select 1;"), (B, 2, None, "select 'draft';")]);
    let mut h = launch(&cfg, &dirs);
    console_on(&h, None, "select 'draft';");
    h.app.focus = Focus::Editor;
    h.ctrl('t');
    assert_eq!(h.overlay_kind(), None, "Ctrl+T on a tab without a connection asks for none");
    assert_eq!(h.app.tabs.len(), 3);
    console_on(&h, None, "");
    assert_eq!(h.app.focus, Focus::Editor, "the new console has the focus");
    assert!(bar(&mut h, 120, 40).contains(" 3 console 3 no connection ×"), "{}", bar(&mut h, 120, 40));
    h.keys(" tn");
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 4), "Space t n does the same");
    console_on(&h, None, "");
    h.command("tabnew");
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 5), ":tabnew does the same");
    console_on(&h, None, "");
    // The first tab has a connection: a console there follows it, as before.
    h.keys(" 1");
    h.ctrl('t');
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 6));
    console_on(&h, Some("local-pg"), "");
}

#[test]
fn colon_new_opens_a_console_as_tabnew_does() {
    let mut h = Harness::connected(Lang::En);
    h.command("new");
    assert_eq!(h.overlay_kind(), None, ":new is not the new-profile form");
    assert_eq!(h.app.tabs.len(), 2, ":new opens a console");
    console_on(&h, Some("local-pg"), "");
}

#[test]
fn a_click_on_the_plus_after_the_last_tab_opens_a_console() {
    let mut h = Harness::connected(Lang::En);
    let line = bar(&mut h, 80, 24);
    assert!(line.starts_with(" 1 console 1 ×  + "), "the + is right after the last tab: {line:?}");
    let x = plus(&mut h, 80, 24).expect("a + in the tab bar");
    let y = h.app.layout.tab_bar.y;
    click(&mut h, x, y);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(h.app.tabs.len(), 2, "a click on + opens a console");
    console_on(&h, Some("local-pg"), "");
    assert_eq!(h.app.tabs.active_index(), 1);
    // The new + is after the new last tab.
    let line = bar(&mut h, 80, 24);
    assert!(line.starts_with(" 1 console 1 ×  2 console 2 ×  + "), "{line:?}");
}

#[test]
fn with_many_tabs_the_plus_stays_at_the_right_end_and_opens_a_console() {
    let mut h = Harness::connected(Lang::En);
    for _ in 0..7 {
        h.ctrl('t');
    }
    // A tab in the middle: tabs are hidden on both sides.
    h.keys(" 4");
    assert_eq!(h.app.tabs.active_index(), 3);
    let line = bar(&mut h, 80, 24);
    assert!(line.starts_with('‹') && line.ends_with("› + "), "the + is pinned after ›: {line:?}");
    let x = plus(&mut h, 80, 24).expect("a + in the tab bar");
    assert_eq!(x, 80 - 2, "the + in the last three columns");
    let y = h.app.layout.tab_bar.y;
    click(&mut h, x, y);
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 9), "a click on + opens a console");
    assert_eq!(h.app.tabs.active_index(), 4, "after the active tab, as Ctrl+T");
    console_on(&h, Some("local-pg"), "");
    let line = bar(&mut h, 80, 24);
    assert!(line.ends_with(" + "), "{line:?}");
}

#[test]
fn a_tab_dragged_over_the_plus_lands_last_and_opens_nothing() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('t');
    h.keys(" 1");
    let x = plus(&mut h, 80, 24).expect("a + in the tab bar");
    let (bx, y) = (h.app.layout.tab_bar.x, h.app.layout.tab_bar.y);
    let first = h.app.tab().id;
    // Pressed on the first tab's name, lifted, then over the +.
    h.drag((bx + 4, y), &[(bx + 7, y), (x, y)]);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(h.app.tabs.len(), 2, "no console opens");
    assert_eq!(h.app.tabs.iter().map(|t| t.id).last(), Some(first), "the tab lands last");
}

#[test]
fn with_no_profile_ctrl_t_on_the_welcome_panel_opens_a_console_without_a_connection() {
    let mut h = no_profiles(Lang::En);
    assert!(h.screen(80, 24).contains("Welcome"));
    h.ctrl('t');
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(h.app.tabs.len(), 1, "Ctrl+T opens a console on the welcome panel");
    console_on(&h, None, "");
    assert_eq!(h.app.focus, Focus::Editor);
    let screen = h.screen(80, 24);
    assert!(!screen.contains("Welcome"), "the tabs take the welcome panel's place:\n{screen}");
    assert!(bar(&mut h, 80, 24).starts_with(" 1 console 1 no connection ×  + "), "{}", bar(&mut h, 80, 24));
    // `:new` and `Space t n` too.
    h.command("new");
    h.keys(" tn");
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 3));
}

#[test]
fn with_no_profile_a_run_says_how_to_add_a_connection() {
    let mut h = no_profiles(Lang::En);
    h.ctrl('t');
    assert_eq!(h.app.tabs.len(), 1, "a console on the welcome panel");
    h.keys("i");
    h.type_text("select 1;");
    h.key(KeyCode::Esc);
    h.ctrl('e');
    assert_eq!(h.overlay_kind(), None, "nothing to pick a connection from");
    let status = h.status(120, 40);
    assert!(status.contains("No connection to run on yet · Space c n adds one"), "{status}");
    assert!(h.sent().is_empty(), "nothing is sent");
    // The key it names works from there.
    h.keys(" cn");
    assert!(h.form_open(), "Space c n opens the new-profile form");
}

/// The welcome panel's run step is ticked by a statement that ran, not by the run key: with no
/// profile nothing runs, so the step stays open.
#[test]
fn the_run_step_is_ticked_only_by_a_statement_that_ran() {
    let mut h = no_profiles(Lang::En);
    h.app.tips.paused = false;
    let run_step = |h: &mut Harness| {
        let screen = h.screen(120, 40);
        let line = screen.lines().find(|l| l.contains("Run your first query")).map(str::to_string);
        line.unwrap_or_else(|| panic!("no run step on the welcome panel:\n{screen}"))
    };
    let line = run_step(&mut h);
    assert!(line.contains("[ ]"), "{line}");
    h.ctrl('t');
    h.keys("i");
    h.type_text("select 1");
    h.key(KeyCode::Esc);
    h.ctrl('e');
    let status = h.status(120, 40);
    assert!(status.contains("No connection to run on yet"), "{status}");
    h.ctrl('w');
    assert!(h.app.tabs.is_empty(), "the console is closed");
    let line = run_step(&mut h);
    assert!(line.contains("[ ]"), "nothing ran, so the step is still open: {line}");
    // A statement that runs ticks it.
    let mut h = Harness::connected(Lang::En);
    h.app.tips.paused = false;
    let step = STEPS.iter().find(|s| s.action == Action::RunStatement).unwrap();
    h.ctrl('t');
    h.keys("i");
    h.type_text("select 1");
    h.key(KeyCode::Esc);
    assert!(!h.app.step_done(step));
    h.ctrl('e');
    assert!(h.app.tab().exec.running.is_some());
    assert!(h.app.step_done(step));
}

/// Three consoles without a connection at 80x24: once the names are at their shortest, the
/// "no connection" mark gives way too, so two of them or more show beside the `+`. While every
/// tab fits, the mark keeps its words.
#[test]
fn the_no_connection_mark_shrinks_when_the_tabs_do_not_fit() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = no_profiles(lang);
        h.ctrl('t');
        let words = h.app.i18n.label(datarig_i18n::Label::TabUnbound).to_string();
        let line = bar(&mut h, 80, 24);
        assert!(line.contains(&format!(" {words} ×")), "the whole words while the tab fits: {line:?}");
        h.ctrl('t');
        h.ctrl('t');
        assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 3));
        let line = bar(&mut h, 80, 24);
        assert!(line.matches('×').count() >= 2, "two tabs or more in view: {line:?}");
        assert!(line.trim_end().ends_with(" +"), "the + after them: {line:?}");
        if lang == Lang::En {
            insta::assert_snapshot!("unbound_marks_shrink_en_80x24", line);
        }
    }
}

/// In a tab without a connection the hint line says that a run asks for one first; in a tab
/// with a connection it says `run`, as before.
#[test]
fn the_hint_line_says_that_a_run_asks_for_a_connection_in_a_tab_without_one() {
    for lang in [Lang::En, Lang::Ko] {
        let dirs = Dirs::new(&format!("hint-{lang:?}"));
        let cfg = test_db_config();
        dirs.workspace(&[(A, 1, Some(&cfg.connections[0]), "select 1;"), (B, 2, None, "select 'draft';")]);
        let mut h = launch_in(&cfg, &dirs, lang);
        console_on(&h, None, "select 'draft';");
        h.app.focus = Focus::Editor;
        let asks = format!("Ctrl+E {}", h.app.i18n.label(datarig_i18n::Label::HintRunAsks));
        let lines = [h.status(80, 24), h.status(120, 40)];
        assert!(lines.iter().all(|l| l.contains(&asks)), "{lines:#?}");
        if lang == Lang::En {
            insta::assert_snapshot!("unbound_console_status_en_80x24", lines[0]);
            insta::assert_snapshot!("unbound_console_status_en_120x40", lines[1]);
        }
        // The tab with a connection: the run key runs there.
        h.keys(" 1");
        console_on(&h, Some("local-pg"), "select 1;");
        let status = h.status(120, 40);
        let run = h.app.i18n.label(datarig_i18n::Label::HintRun).to_string();
        assert!(status.contains(&format!("Ctrl+E {run} ·")) && !status.contains(&asks), "{status}");
    }
}

#[test]
fn restore_keeps_a_console_without_a_connection_that_has_text_and_drops_a_blank_one() {
    let dirs = Dirs::new("restore");
    let cfg = test_db_config();
    dirs.workspace(&[
        (A, 1, Some(&cfg.connections[0]), "select 1;"),
        (B, 2, None, "select 'kept';"),
        (C, 3, None, "  \n"),
    ]);
    let h = launch(&cfg, &dirs);
    let tabs: Vec<(Option<String>, String)> = h
        .app
        .tabs
        .iter()
        .map(|t| (t.profile.and_then(|id| h.app.profile(id)).map(|p| p.name.clone()), t.editor.text()))
        .collect();
    assert_eq!(
        tabs,
        [(Some("local-pg".to_string()), "select 1;".to_string()), (None, "select 'kept';".to_string())],
        "the blank console without a connection is not restored"
    );
    assert!(dirs.console(B).exists());
    assert!(!dirs.console(C).exists(), "its file goes");
    assert!(h.app.notices.is_empty(), "nothing to say about it: {:?}", h.app.notices);
}

#[test]
fn the_plus_lights_up_under_the_pointer_and_a_right_or_middle_click_does_nothing() {
    let mut h = Harness::connected(Lang::En);
    let x = plus(&mut h, 80, 24).expect("a + in the tab bar");
    let y = h.app.layout.tab_bar.y;
    let plain = h.draw(80, 24).backend().buffer()[(x, y)].clone();
    h.mouse(MouseEventKind::Moved, x, y);
    assert_eq!(h.app.pointer_on, Some(PointerOn::Tab(TabHit::New)));
    let t = h.draw(80, 24);
    let buf = t.backend().buffer();
    assert_eq!(buf[(x, y)].symbol(), "+");
    assert_ne!(buf[(x, y)].bg, plain.bg, "lit under the pointer");
    assert_eq!((buf[(x - 1, y)].bg, buf[(x + 1, y)].bg), (buf[(x, y)].bg, buf[(x, y)].bg), "the blanks too");
    // Its blanks are the same target.
    h.mouse(MouseEventKind::Moved, x + 1, y);
    assert_eq!(h.app.pointer_on, Some(PointerOn::Tab(TabHit::New)));
    // Off it, it is drawn as before.
    h.mouse(MouseEventKind::Moved, x - 5, y);
    assert_eq!(h.app.pointer_on, Some(PointerOn::Tab(TabHit::Tab(0))));
    assert_eq!(h.draw(80, 24).backend().buffer()[(x, y)].bg, plain.bg);
    // No menu on it, and a middle click opens nothing.
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(h.overlay_kind(), None, "the + has no menu");
    h.mouse(MouseEventKind::Down(MouseButton::Middle), x, y);
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 1));
}

#[test]
fn colon_new_runs_the_command_and_the_search_still_finds_the_new_profile_action() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('k');
    h.type_text("new");
    let screen = h.screen(120, 40);
    assert!(screen.contains("New console tab"), "{screen}");
    assert!(screen.contains("New connection profile"), "conn.new keeps its label in the search:\n{screen}");
    h.key(KeyCode::Enter);
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 2), "the command, first in the list, runs");
}

#[test]
fn with_no_profile_the_banner_ctrl_o_and_space_c_s_name_the_key_that_adds_one() {
    let mut h = no_profiles(Lang::En);
    h.ctrl('t');
    let screen = h.screen(80, 24);
    assert!(screen.contains("No connection yet · Space c n adds one"), "{screen}");
    assert!(!screen.contains("Space c s"), "no key that has nothing to pick:\n{screen}");
    h.keys(" cs");
    assert_eq!(h.overlay_kind(), None);
    let status = h.status(80, 24);
    assert!(status.contains("No connection yet · Space c n adds one"), "{status}");
    h.app.transient = None;
    h.ctrl('o');
    assert_eq!(h.overlay_kind(), None);
    let status = h.status(80, 24);
    assert!(status.contains("No connection yet · Space c n adds one"), "{status}");
    // Pasting text into the console types it (a URL makes a profile only on the welcome panel
    // and in the explorer).
    h.keys("i");
    h.event(ratatui::crossterm::event::Event::Paste("select 2;".into()));
    assert_eq!(h.app.tab().editor.text(), "select 2;");
    assert!(!h.form_open());
}

#[test]
fn with_no_profile_closing_the_last_console_brings_the_welcome_panel_back() {
    let mut h = no_profiles(Lang::En);
    h.ctrl('t');
    assert!(!h.screen(80, 24).contains("Welcome"));
    h.ctrl('w');
    assert!(h.app.tabs.is_empty());
    assert!(h.screen(80, 24).contains("Welcome"), "{}", h.screen(80, 24));
    // Its keys work again there.
    h.app.focus = Focus::Editor;
    h.ctrl('t');
    assert_eq!(h.app.tabs.len(), 1);
}

/// With no profile, a console closed by mistake comes back from the welcome panel: `Space t u`
/// and the tab list work there as in the empty workspace.
#[test]
fn with_no_profile_a_closed_console_comes_back_from_the_welcome_panel() {
    let mut h = no_profiles(Lang::En);
    h.ctrl('t');
    h.keys("i");
    h.type_text("select 'kept';");
    h.key(KeyCode::Esc);
    h.ctrl('w');
    assert!(h.app.tabs.is_empty() && h.screen(80, 24).contains("Welcome"));
    h.keys(" tu");
    assert_eq!(h.app.tabs.len(), 1, "Space t u brings it back");
    console_on(&h, None, "select 'kept';");
    h.ctrl('w');
    assert!(h.app.tabs.is_empty());
    h.keys(" tt");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::TabList), "the tab list lists the closed console");
    h.key(KeyCode::Enter);
    assert_eq!((h.overlay_kind(), h.app.tabs.len()), (None, 1));
    console_on(&h, None, "select 'kept';");
}

#[test]
fn a_new_console_without_a_connection_comes_back_with_its_text_and_a_blank_one_does_not() {
    let dirs = Dirs::new("roundtrip");
    let cfg = test_db_config();
    dirs.workspace(&[(A, 1, Some(&cfg.connections[0]), "select 1;"), (B, 2, None, "select 'draft';")]);
    let mut h = launch(&cfg, &dirs);
    h.app.focus = Focus::Editor;
    h.ctrl('t');
    h.ctrl('t');
    h.keys("i");
    h.type_text("select 'new';");
    h.key(KeyCode::Esc);
    h.advance(AUTOSAVE);
    let nos: Vec<u32> = h.app.tabs.iter().map(|t| t.doc.console_no).collect();
    assert_eq!(nos, [1, 2, 3, 4]);
    drop(h);
    let h = relaunch(&dirs.0.join("state"), || launch(&cfg, &dirs));
    let tabs: Vec<(u32, Option<String>, String)> = h
        .app
        .tabs
        .iter()
        .map(|t| {
            (t.doc.console_no, t.profile.and_then(|id| h.app.profile(id)).map(|p| p.name.clone()), t.editor.text())
        })
        .collect();
    assert_eq!(
        tabs,
        [
            (1, Some("local-pg".to_string()), "select 1;".to_string()),
            (2, None, "select 'draft';".to_string()),
            (4, None, "select 'new';".to_string()),
        ],
        "the blank one (3) is not restored"
    );
    assert!(h.app.notices.is_empty(), "nothing to say about it: {:?}", h.app.notices);
}

// ── screens ────────────────────────────────────────────────────────────────

const SIZES: [(u16, u16); 2] = [(80, 24), (120, 40)];

fn tag(lang: Lang) -> &'static str {
    if lang == Lang::En { "en" } else { "ko" }
}

/// The tab bar with its `+` while every tab fits, and once the tabs scroll (`‹ ›`, the `+`
/// pinned at the right end).
#[test]
fn the_plus_in_the_tab_bar_en_ko() {
    for lang in [Lang::En, Lang::Ko] {
        for (w, hh) in SIZES {
            let mut h = Harness::connected(lang);
            h.ctrl('t');
            assert_screen!(format!("plus_normal_{}_{w}x{hh}", tag(lang)), lang, h.draw(w, hh));
            for _ in 0..10 {
                h.ctrl('t');
            }
            h.keys(" 6");
            let line = bar(&mut h, w, hh);
            assert!(line.starts_with('‹') && line.ends_with("› + "), "{line:?}");
            assert_screen!(format!("plus_overflow_{}_{w}x{hh}", tag(lang)), lang, h.draw(w, hh));
        }
    }
}

/// A new console without a connection, from a tab without one: its banner and its tab (M1 at
/// 120x40; at 80x24 the tabs scroll, M2).
#[test]
fn a_new_console_without_a_connection_en_ko() {
    for lang in [Lang::En, Lang::Ko] {
        for (w, hh) in SIZES {
            let dirs = Dirs::new(&format!("screen-{}-{w}", tag(lang)));
            let cfg = test_db_config();
            dirs.workspace(&[(A, 1, Some(&cfg.connections[0]), "select 1;"), (B, 2, None, "select 'draft';")]);
            let mut h = launch_in(&cfg, &dirs, lang);
            h.app.focus = Focus::Editor;
            h.ctrl('t');
            h.keys("i");
            h.type_text("select status, count(*)");
            h.key(KeyCode::Enter);
            h.type_text("from orders group by status;");
            h.key(KeyCode::Esc);
            assert_screen!(format!("new_console_{}_{w}x{hh}", tag(lang)), lang, h.draw(w, hh));
        }
    }
}

/// No profile yet: the welcome panel names the key that opens a console, and that console says
/// how to add a connection.
#[test]
fn with_no_profile_the_welcome_panel_and_its_console_en_ko() {
    for lang in [Lang::En, Lang::Ko] {
        for (w, hh) in SIZES {
            let mut h = no_profiles(lang);
            if lang == Lang::En {
                assert!(h.screen(w, hh).contains("Ctrl+T   New console without a connection"), "{}", h.screen(w, hh));
            }
            assert_screen!(format!("welcome_new_console_{}_{w}x{hh}", tag(lang)), lang, h.draw(w, hh));
            h.ctrl('t');
            h.keys("i");
            h.type_text("select 1;");
            h.key(KeyCode::Esc);
            h.ctrl('e');
            assert_screen!(format!("no_profile_console_{}_{w}x{hh}", tag(lang)), lang, h.draw(w, hh));
        }
    }
}
