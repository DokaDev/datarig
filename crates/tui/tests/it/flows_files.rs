//! `.sql` files from anywhere on disk, each in a tab of its own: `:e <path>` and `Space f o` open
//! one, `Ctrl+S` and `:w` write it (only when asked), `:w <path>` and `Space f a` save a tab as
//! a file. `*` says the text is not in the file yet; that text is kept in the state folder, so
//! quitting asks nothing and the next start brings it back. Closing asks. A file changed on
//! disk is seen when its tab is entered and before each write. Real files in temporary folders.
use crate::common;
use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbEvent};
use datarig_core::paths::Paths;
use datarig_core::policy::Policy;
use datarig_core::profile::ConnectionConfig;
use datarig_core::scripts::ScriptStore;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{AUTOSAVE, Startup};
use ratatui::crossterm::event::KeyCode;
use std::path::{MAIN_SEPARATOR as SEP, PathBuf};
use std::sync::Arc;

struct Dirs(PathBuf);

impl Dirs {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("datarig-files-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["data/scripts", "state", "home/work"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        Dirs(root)
    }
    fn paths(&self) -> Paths {
        Paths { data: Some(self.0.join("data")), state: Some(self.0.join("state")) }
    }
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }
    /// `~/work/<name>`, the folder datarig is started from.
    fn work(&self, name: &str) -> PathBuf {
        self.home().join("work").join(name)
    }
    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.work(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }
    #[cfg(unix)]
    fn errors_log(&self) -> String {
        self.paths().errors_log().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        #[cfg(unix)]
        for d in ["home/work", "home/work/locked"] {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(self.0.join(d), std::fs::Permissions::from_mode(0o755));
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config() -> Config {
    let mut cfg = Config { connections: vec![ConnectionConfig::test_db()], ..Config::default() };
    cfg.policies.insert("prod", Policy { read_only: true, ..Policy::default() });
    cfg
}

/// The app as the binary starts it, on `dirs`: home is `dirs.home()`, started from `~/work`.
fn launch(cfg: &Config, dirs: &Dirs) -> Harness {
    launch_in(cfg, dirs, Lang::En)
}

/// [`launch`] in `lang`.
fn launch_in(cfg: &Config, dirs: &Dirs, lang: Lang) -> Harness {
    let (mut app, clock) = new_app_with_clock(cfg, lang);
    let store = Arc::new(MemoryStore::new());
    app.set_secret_store(store.clone() as Arc<dyn SecretStore>);
    app.set_paths(dirs.paths());
    let home = dirs.home().to_string_lossy().into_owned();
    app.set_env_lookup(Arc::new(move |k: &str| (k == "HOME").then(|| home.clone())));
    app.set_launch_dir(Some(dirs.home().join("work")));
    let driver = FakeDriver::default();
    let fake = driver.clone();
    app.set_drivers(Arc::new(move |name: &str| {
        matches!(name, "postgres").then(|| Arc::new(fake.clone()) as Arc<dyn datarig_core::driver::Driver>)
    }));
    app.launch(Startup::Normal);
    Harness { app, cancelled: driver.any_cancel.clone(), driver, store, clock }
}

/// Connected to the test profile of `cfg`, its console's editor focused.
fn connected_on(cfg: &Config, dirs: &Dirs) -> Harness {
    let mut h = launch(cfg, dirs);
    h.explore("local-pg");
    h.key(KeyCode::Enter);
    h.meta_db("local-pg", DbEvent::Connected);
    h.key(KeyCode::Tab);
    h
}

/// [`connected_on`] the test profile.
fn connected(dirs: &Dirs) -> Harness {
    connected_on(&config(), dirs)
}

/// Type `text` at the end of the active tab (Normal mode after).
fn append(h: &mut Harness, text: &str) {
    h.keys("Go");
    h.type_text(text);
    h.key(KeyCode::Esc);
}

fn text(h: &Harness) -> String {
    h.app.tab().editor.text()
}

fn notices(h: &Harness) -> Vec<String> {
    let mut v: Vec<String> = h.app.notices.iter().map(|n| h.app.i18n.msg(&n.msg).to_string()).collect();
    v.extend(h.app.status.iter().map(|n| h.app.i18n.msg(&n.msg).to_string()));
    v.extend(h.app.transient.iter().map(|(n, _)| h.app.i18n.msg(&n.msg).to_string()));
    v
}

/// Statements sent to the server since the last call.
fn sent_statements(h: &mut Harness) -> Vec<String> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::Execute { statements, .. } => Some(statements),
            _ => None,
        })
        .flatten()
        .collect()
}

#[cfg(unix)]
fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn e_with_a_path_opens_the_file_in_a_tab_of_its_own() {
    let dirs = Dirs::new("open");
    dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    let tabs = h.app.tabs.len();
    h.command("e ~/work/query.sql");
    assert_eq!(h.app.tabs.len(), tabs + 1, "a tab of its own\n{}", h.screen(120, 40));
    assert_eq!(text(&h), "select 1;\n");
    let screen = h.screen(120, 40);
    assert!(screen.contains(" query.sql ×"), "the tab is named after the file\n{screen}");
    assert!(screen.contains(&format!("Query · ~{SEP}work{SEP}query.sql")), "the pane names the path\n{screen}");
    assert!(screen.contains("local-pg"), "on the active tab's connection\n{screen}");
    // Relative to the folder datarig was started from, and `../`.
    h.command("e ./query.sql");
    assert_eq!(h.app.tabs.len(), tabs + 1, "the same file: its tab");
    h.command("e ../work/query.sql");
    assert_eq!(h.app.tabs.len(), tabs + 1, "the same file: its tab");
}

#[test]
fn an_edit_shows_a_star_and_ctrl_s_writes_the_file_byte_for_byte() {
    let dirs = Dirs::new("save");
    let file = dirs.put("bom.sql", b"\xEF\xBB\xBFselect 1;\r\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/bom.sql");
    assert_eq!(text(&h), "select 1;\n");
    assert!(!h.screen(120, 40).contains("bom.sql *"), "no star before an edit");
    append(&mut h, "select 2;");
    h.advance(AUTOSAVE);
    assert!(h.screen(120, 40).contains("bom.sql *"), "the star: not in the file yet\n{}", h.screen(120, 40));
    assert_eq!(std::fs::read(&file).unwrap(), b"\xEF\xBB\xBFselect 1;\r\n", "saved only when asked");
    h.ctrl('s');
    // The text (a blank line, then the new one) in the file's own form: its mark and CRLF.
    assert_eq!(std::fs::read(&file).unwrap(), b"\xEF\xBB\xBFselect 1;\r\n\r\nselect 2;", "its own form");
    let screen = h.screen(120, 40);
    assert!(!screen.contains("bom.sql *"), "saved: no star\n{screen}");
    assert!(screen.contains("Saved bom.sql"), "{screen}");
    // `:w` too.
    append(&mut h, "select 3;");
    h.command("w");
    assert!(std::fs::read_to_string(&file).unwrap().ends_with("select 2;\r\nselect 3;"));
}

#[test]
fn closing_a_file_tab_with_changes_asks_save_drop_or_keep() {
    let dirs = Dirs::new("close");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    let tabs = h.app.tabs.len();
    h.command("e ~/work/query.sql");
    append(&mut h, "select 2;");
    for keep in [KeyCode::Esc, KeyCode::Enter] {
        h.ctrl('w');
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "Ctrl+W asks");
        let screen = h.screen(80, 24);
        assert!(screen.contains("Close query.sql?"), "{screen}");
        assert!(screen.contains("s: save to the file, then close"), "{screen}");
        h.key(keep);
        assert_eq!(h.app.tabs.len(), tabs + 1, "{keep:?} keeps the tab");
    }
    h.ctrl('w');
    h.keys("d");
    assert_eq!(h.app.tabs.len(), tabs, "d closes");
    assert_eq!(std::fs::read(&file).unwrap(), b"select 1;\n", "and drops the changes");
    h.command("e ~/work/query.sql");
    append(&mut h, "select 3;");
    h.ctrl('w');
    h.keys("s");
    assert_eq!(h.app.tabs.len(), tabs, "s closes");
    assert_eq!(std::fs::read(&file).unwrap(), b"select 1;\n\nselect 3;", "after saving");
}

#[test]
fn quit_asks_nothing_and_the_next_start_brings_the_unsaved_text_back() {
    let dirs = Dirs::new("restart");
    let file = dirs.put("query.sql", b"select 1;\n");
    let cfg = config();
    let mut h = connected_on(&cfg, &dirs);
    h.command("e ~/work/query.sql");
    append(&mut h, "select 'kept';");
    h.advance(AUTOSAVE);
    h.command("qa");
    assert!(h.app.quit, "no question");
    drop(h);
    assert_eq!(std::fs::read(&file).unwrap(), b"select 1;\n", "the file as it was");
    let mut h = relaunch(&dirs.0.join("state"), || launch(&cfg, &dirs));
    assert!(text(&h).contains("select 'kept';"), "the unsaved text wins\n{}", h.screen(120, 40));
    assert!(h.screen(120, 40).contains("query.sql *"), "with its star\n{}", h.screen(120, 40));
}

#[test]
fn a_clean_tab_changed_on_disk_is_reloaded_when_entered() {
    let dirs = Dirs::new("reload");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    h.keys("gT");
    std::fs::write(&file, b"select 'outside';\n").unwrap();
    h.keys("gt");
    assert_eq!(text(&h), "select 'outside';\n", "{}", h.screen(120, 40));
    assert!(notices(&h).iter().any(|n| n == "Reloaded query.sql: it changed on disk"), "{:?}", notices(&h));
}

#[test]
fn an_unsaved_tab_changed_on_disk_asks_at_save() {
    let dirs = Dirs::new("conflict");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    append(&mut h, "select 'mine';");
    h.keys("gT");
    std::fs::write(&file, b"select 'outside';\n").unwrap();
    h.keys("gt");
    assert!(text(&h).contains("select 'mine';"), "the tab keeps its text");
    h.ctrl('s');
    let screen = h.screen(120, 40);
    assert!(screen.contains("Changed outside datarig"), "{screen}");
    assert!(screen.contains("“query.sql” changed on disk"), "naming the file\n{screen}");
    h.key(KeyCode::Esc);
    assert_eq!(std::fs::read(&file).unwrap(), b"select 'outside';\n", "nothing written");
    h.ctrl('s');
    h.keys("o");
    assert!(std::fs::read_to_string(&file).unwrap().contains("select 'mine';"), "o overwrites");
}

#[test]
fn save_as_onto_another_existing_file_asks_and_enter_keeps_it() {
    let dirs = Dirs::new("save-as");
    let other = dirs.put("other.sql", b"select 'other';\n");
    let mut h = connected(&dirs);
    h.keys("i");
    h.type_text("select 'console';");
    h.key(KeyCode::Esc);
    h.command("w ~/work/other.sql");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Replace the file?"), "{screen}");
    h.key(KeyCode::Enter);
    assert_eq!(std::fs::read(&other).unwrap(), b"select 'other';\n", "Enter keeps it");
    h.command("w ~/work/other.sql");
    h.keys("y");
    assert_eq!(std::fs::read(&other).unwrap(), b"select 'console';", "y replaces it");
    let screen = h.screen(120, 40);
    assert!(screen.contains(" other.sql ×"), "the tab shows the file now\n{screen}");
    // A new file: no question.
    h.command("w ~/work/new.sql");
    assert_eq!(std::fs::read(dirs.work("new.sql")).unwrap(), b"select 'console';");
}

#[cfg(unix)]
#[test]
fn a_read_only_file_opens_and_its_save_is_refused_in_words() {
    let dirs = Dirs::new("read-only");
    let file = dirs.put("query.sql", b"select 1;\n");
    set_mode(&file, 0o444);
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    assert!(h.screen(120, 40).contains("read-only file"), "{}", h.screen(120, 40));
    append(&mut h, "select 2;");
    h.ctrl('s');
    assert_eq!(std::fs::read(&file).unwrap(), b"select 1;\n");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Not saved: query.sql is read-only · :w <path> saves a copy"), "{screen}");
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_refuses_the_save_in_words() {
    let dirs = Dirs::new("locked");
    std::fs::create_dir_all(dirs.work("locked")).unwrap();
    let file = dirs.put("locked/query.sql", b"select 1;\n");
    set_mode(&dirs.work("locked"), 0o555);
    let mut h = connected(&dirs);
    h.command("e ~/work/locked/query.sql");
    append(&mut h, "select 2;");
    h.ctrl('s');
    assert_eq!(std::fs::read(&file).unwrap(), b"select 1;\n");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Not saved: the folder cannot be written · :w <path> saves elsewhere"), "{screen}");
}

/// What is said while the status bar says that a transaction is gone waits, and none of it that failed is lost:
/// each is shown in its turn, and `:msg` has it then.
#[cfg(unix)]
#[test]
fn a_save_that_failed_is_shown_after_the_transaction_that_is_gone() {
    use datarig_core::driver::Outcome;
    use std::time::Duration;
    const GONE: &str = "Reconnected; the transaction that was open is gone";
    const FAILED: &str = "Not saved: the folder cannot be written";
    let fade = |h: &mut Harness| h.app.transient.as_mut().unwrap().1 -= Duration::from_secs(3);
    for works_then in [false, true] {
        let dirs = Dirs::new("waits");
        std::fs::create_dir_all(dirs.work("locked")).unwrap();
        dirs.put("locked/query.sql", b"select 1;\n");
        let mut h = connected(&dirs);
        h.command("e ~/work/locked/query.sql");
        append(&mut h, "select 2;");
        let tab = h.app.tabs.active_index();
        h.tab_db(tab, DbEvent::Connected);
        h.ctrl('e');
        let id = h.app.tab().exec.query_id;
        h.tab_db(tab, DbEvent::Block(true));
        h.tab_db(tab, DbEvent::TxOpen(true));
        h.tab_db(tab, DbEvent::Done { id, outcome: Outcome::Affected(1), elapsed: Duration::ZERO });
        h.tab_db(tab, DbEvent::Lost { error: "server closed the connection".into() });
        h.ctrl('e');
        h.tab_db(tab, DbEvent::Connected);
        assert!(h.status(200, 45).contains(GONE), "{}", h.status(200, 45));
        set_mode(&dirs.work("locked"), 0o555);
        h.ctrl('s');
        set_mode(&dirs.work("locked"), 0o755);
        // The answer to the next key does not take its place: a save that works, or a hint.
        let last = match works_then {
            true => {
                h.ctrl('s');
                "Saved query.sql"
            }
            false => {
                h.command("commit");
                "No transaction is open in this tab"
            }
        };
        assert!(h.status(200, 45).contains(GONE), "{}", h.status(200, 45));
        fade(&mut h);
        assert!(h.status(200, 45).contains(FAILED), "{}", h.status(200, 45));
        assert!(h.app.last_status.as_ref().is_some_and(|m| m.contains(FAILED)), "{:?}", h.app.last_status);
        fade(&mut h);
        assert!(h.status(200, 45).contains(last), "{}", h.status(200, 45));
    }
}

#[cfg(unix)]
#[test]
fn the_same_file_through_a_link_focuses_its_tab() {
    let dirs = Dirs::new("link");
    dirs.put("query.sql", b"select 1;\n");
    std::os::unix::fs::symlink(dirs.work("query.sql"), dirs.work("link.sql")).unwrap();
    let mut h = connected(&dirs);
    let tabs = h.app.tabs.len();
    h.command("e ~/work/query.sql");
    h.keys("gT");
    h.command("e ~/work/link.sql");
    assert_eq!(h.app.tabs.len(), tabs + 1, "one tab per file");
    assert_eq!(text(&h), "select 1;\n", "its tab is active");
}

#[test]
fn a_name_still_opens_a_saved_query_and_a_path_into_the_scripts_folder_too() {
    let dirs = Dirs::new("names");
    std::fs::create_dir_all(dirs.0.join("data/scripts/reports")).unwrap();
    std::fs::write(dirs.0.join("data/scripts/reports/daily.sql"), b"select 'daily';\n").unwrap();
    let mut h = connected(&dirs);
    h.command("e reports/daily");
    assert_eq!(h.app.tab().script(), Some("reports/daily.sql"));
    h.keys("gT");
    let path = dirs.0.join("data/scripts/reports/daily.sql");
    h.command(&format!("e {}", path.display()));
    assert_eq!(h.app.tab().script(), Some("reports/daily.sql"), "the saved query's own tab");
    assert_eq!(h.app.tabs.len(), 2, "no second tab");
}

#[test]
fn files_that_cannot_be_read_exactly_are_refused_in_words() {
    let dirs = Dirs::new("refused");
    dirs.put("latin1.sql", b"select 'caf\xE9';\n");
    let big = dirs.work("dump.sql");
    std::fs::File::create(&big).unwrap().set_len(21 * 1024 * 1024).unwrap();
    let mut h = connected(&dirs);
    let tabs = h.app.tabs.len();
    h.command("e ~/work/latin1.sql");
    assert!(h.screen(120, 40).contains("Not opened: latin1.sql is not UTF-8 or UTF-16 text"), "{}", h.screen(120, 40));
    h.command("e ~/work/dump.sql");
    assert!(
        h.screen(120, 40).contains("Not opened: dump.sql is 21 MB; files over 20 MB are not opened here"),
        "{}",
        h.screen(120, 40)
    );
    assert_eq!(h.app.tabs.len(), tabs, "nothing opened");
}

/// A CRLF file is edited as lines; its statements are sent with CRLF, as the file holds them
/// (the bytes a run sent before files were edited as lines). The same for a saved query. A file
/// of mixed line endings keeps CR in its lines, as before.
#[test]
fn statements_of_a_crlf_file_are_sent_with_crlf() {
    let dirs = Dirs::new("crlf");
    dirs.put("crlf.sql", b"select 1,\r\n  2;\r\n");
    dirs.put("mixed.sql", b"select 3,\r\n  4;\n");
    std::fs::write(dirs.0.join("data/scripts/saved.sql"), b"select 5,\r\n  6;\r\n").unwrap();
    let cfg = config();
    let mut store = ScriptStore::open(&dirs.0.join("data"));
    store.bind("saved.sql", Some(cfg.connections[0].id)).unwrap();
    let mut h = connected_on(&cfg, &dirs);
    sent_statements(&mut h);
    for (open, want) in [
        ("e saved", "select 5,\r\n  6"),
        ("e ~/work/crlf.sql", "select 1,\r\n  2"),
        ("e ~/work/mixed.sql", "select 3,\r\n  4"),
    ] {
        h.command(open);
        h.keys("gg");
        h.ctrl('e');
        let sent = sent_statements(&mut h);
        assert!(sent.iter().any(|s| s.trim_end_matches(';') == want), "{open}: {sent:?}");
    }
}

/// A file tab on a read-only profile refuses a write exactly as a console does: nothing is sent.
#[test]
fn a_file_tab_on_a_read_only_profile_refuses_a_write_as_a_console_does() {
    let dirs = Dirs::new("ro-profile");
    dirs.put("write.sql", b"DELETE FROM shop.users WHERE id = 1;\n");
    let mut cfg = config();
    cfg.connections[0].policy = Some("prod".into());
    let mut h = connected_on(&cfg, &dirs);
    h.command("e ~/work/write.sql");
    assert_eq!(text(&h), "DELETE FROM shop.users WHERE id = 1;\n");
    sent_statements(&mut h);
    h.ctrl('e');
    assert!(sent_statements(&mut h).is_empty(), "nothing sent");
    let blocked = matches!(h.app.status.as_ref().map(|n| &n.msg), Some(Msg::SafetyReadOnlyBlocked { .. }));
    assert!(blocked, "refused as a console is: {:?}", notices(&h));
}

/// A file's text never reaches the error log or a notice, even when its save fails.
#[cfg(unix)]
#[test]
fn a_file_that_fails_to_save_never_puts_its_text_in_the_log_or_a_notice() {
    const MARKER: &str = "zz-marker-5c1e";
    let dirs = Dirs::new("marker");
    std::fs::create_dir_all(dirs.work("locked")).unwrap();
    let file = dirs.put("locked/secret.sql", format!("select '{MARKER}';\n").as_bytes());
    let mut h = connected(&dirs);
    h.command("e ~/work/locked/secret.sql");
    assert!(text(&h).contains(MARKER));
    set_mode(&dirs.work("locked"), 0o555);
    append(&mut h, &format!("select '{MARKER}2';"));
    h.ctrl('s');
    set_mode(&file, 0o444);
    h.ctrl('s');
    h.advance(AUTOSAVE);
    assert!(!notices(&h).is_empty(), "the failure is said");
    assert!(notices(&h).iter().all(|n| !n.contains(MARKER)), "{:?}", notices(&h));
    assert!(!dirs.errors_log().contains(MARKER), "the error log");
}

/// The `:` line completes a path argument from the names of its folder, as the export path
/// field does: a folder goes into the argument, a file runs the command. Until an entry is
/// picked, `Enter` runs what was typed.
#[test]
fn the_command_line_completes_paths() {
    let dirs = Dirs::new("complete");
    dirs.put("query.sql", b"select 1;\n");
    std::fs::create_dir_all(dirs.work("sales")).unwrap();
    dirs.put("sales/daily.sql", b"select 'daily';\n");
    let mut h = connected(&dirs);
    h.ctrl('k');
    h.type_text("e ~/work/q");
    let screen = h.screen(120, 40);
    assert!(screen.contains("~/work/query.sql"), "{screen}");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Enter);
    assert_eq!(text(&h), "select 1;\n", "the picked file opened");
    h.ctrl('k');
    h.type_text("e ./sa");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Enter);
    assert_eq!(h.cmdline().map(|c| c.input.text().to_string()).as_deref(), Some("e ./sales/"), "a folder goes in");
    h.type_text("d");
    h.key(KeyCode::Tab);
    h.key(KeyCode::Enter);
    assert_eq!(text(&h), "select 'daily';\n");
    // Typed whole, `Enter` runs it as typed (never the top entry).
    h.command("w ~/work/q");
    assert_eq!(std::fs::read(dirs.work("q")).unwrap(), b"select 'daily';\n", "saved as typed");
}

/// `Space f o` opens the browser in the folder datarig was started from: `.sql` files as they
/// are, the rest dimmed; any file opens. `Space f a` saves the tab as a file there.
#[test]
fn space_f_o_opens_a_file_and_space_f_a_saves_a_tab_as_one() {
    let dirs = Dirs::new("browse");
    dirs.put("query.sql", b"select 1;\n");
    dirs.put("readme.md", b"notes\n");
    let mut h = connected(&dirs);
    h.key(KeyCode::Esc);
    h.keys(" fo");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    let screen = h.screen(120, 40);
    // The top row writes a folder under the home folder as its field takes it, `~/` and `/`, on
    // every platform.
    assert!(screen.contains("Open a file") && screen.contains("~/work/"), "{screen}");
    assert!(screen.contains("query.sql") && screen.contains("readme.md"), "{screen}");
    h.type_text("~/work/readme.md");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(text(&h), "notes\n", "any file opens");
    // A console saved as a file in the browser: a name typed is a file in the folder shown.
    h.app.dispatch(datarig_tui::app::action::Action::NewTab);
    h.keys("i");
    h.type_text("select 'new';");
    h.key(KeyCode::Esc);
    h.keys(" fa");
    assert!(h.screen(120, 40).contains("Save as a file"), "{}", h.screen(120, 40));
    h.type_text("new.sql");
    h.key(KeyCode::Enter);
    assert_eq!(std::fs::read(dirs.work("new.sql")).unwrap(), b"select 'new';");
    assert!(h.screen(120, 40).contains(" new.sql ×"), "the tab shows the file\n{}", h.screen(120, 40));
}

/// With no connection profile at all, `:e <path>` and `Space f o` open files from the welcome
/// panel too.
#[test]
fn files_open_from_the_welcome_panel() {
    let dirs = Dirs::new("welcome");
    let file = dirs.put("query.sql", b"select 1;\n");
    let cfg = Config { connections: Vec::new(), ..Config::default() };
    let mut h = launch(&cfg, &dirs);
    if h.form_open() {
        h.key(KeyCode::Esc);
    }
    assert!(h.app.welcome_shown());
    h.command(&format!("e {}", file.display()));
    assert_eq!(text(&h), "select 1;\n", "{}", h.screen(120, 40));
    h.ctrl('w');
    assert!(h.app.welcome_shown());
    h.keys(" fo");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "{}", h.screen(120, 40));
}

/// A second datarig keeps no copy of the text not saved to files: closing and quitting ask.
#[test]
fn a_second_instance_asks_before_closing_or_quitting_with_unsaved_files() {
    let dirs = Dirs::new("second");
    dirs.put("query.sql", b"select 1;\n");
    let cfg = config();
    let _first = launch(&cfg, &dirs);
    let mut h = launch(&cfg, &dirs);
    assert!(h.app.read_only, "the second instance");
    h.command("e ~/work/query.sql");
    append(&mut h, "select 2;");
    h.ctrl('w');
    let screen = h.screen(120, 40);
    assert!(screen.contains("Close query.sql?") && screen.contains("keeps no copy"), "{screen}");
    h.key(KeyCode::Esc);
    h.command("qa");
    assert!(!h.app.quit, "asks first");
    assert!(h.screen(120, 40).contains("keeps no copy"), "{}", h.screen(120, 40));
}

/// At the next start: a file gone comes back only with text not saved (`:w` writes it again);
/// a file changed since its tab last saw it comes back with the question pending.
#[test]
fn restore_keeps_a_gone_file_with_its_text_and_asks_about_a_changed_one() {
    let dirs = Dirs::new("restore");
    let gone = dirs.put("gone.sql", b"select 'gone';\n");
    let clean = dirs.put("clean.sql", b"select 'clean';\n");
    let changed = dirs.put("changed.sql", b"select 1;\n");
    let cfg = config();
    let mut h = connected_on(&cfg, &dirs);
    for f in ["gone", "clean", "changed"] {
        h.command(&format!("e ~/work/{f}.sql"));
    }
    h.command("e ~/work/gone.sql");
    append(&mut h, "select 'mine';");
    h.command("e ~/work/changed.sql");
    append(&mut h, "select 'mine';");
    h.advance(AUTOSAVE);
    h.command("qa");
    drop(h);
    std::fs::remove_file(&gone).unwrap();
    std::fs::remove_file(&clean).unwrap();
    std::fs::write(&changed, b"select 'outside';\n").unwrap();
    let mut h = relaunch(&dirs.0.join("state"), || launch(&cfg, &dirs));
    let names: Vec<String> = h.app.tabs.iter().filter_map(|t| t.doc.file.as_ref().map(|f| f.name())).collect();
    assert!(names.contains(&"gone.sql".to_string()) && !names.contains(&"clean.sql".to_string()), "{names:?}");
    let said = notices(&h).join("\n");
    assert!(said.contains("The file clean.sql is gone; its tab was not restored"), "{said}");
    assert!(said.contains("The file gone.sql is gone; its tab keeps the text that was not saved"), "{said}");
    h.command("e ~/work/changed.sql");
    assert!(text(&h).contains("select 'mine';"), "the text not saved wins");
    h.ctrl('s');
    assert!(h.screen(120, 40).contains("Changed outside datarig"), "{}", h.screen(120, 40));
    h.key(KeyCode::Esc);
    h.command("e ~/work/gone.sql");
    h.ctrl('s');
    assert!(std::fs::read_to_string(&gone).unwrap().contains("select 'mine';"), ":w writes it again");
}

/// `:e!` reads the file again; with changes not in the file it asks first (Enter keeps them).
#[test]
fn e_bang_reloads_from_disk_and_asks_when_it_drops_changes() {
    let dirs = Dirs::new("reload-bang");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    std::fs::write(&file, b"select 'disk';\n").unwrap();
    h.command("e!");
    assert_eq!(text(&h), "select 'disk';\n", "no changes: no question");
    append(&mut h, "select 'mine';");
    h.command("e!");
    assert!(h.screen(120, 40).contains("Reload from disk?"), "{}", h.screen(120, 40));
    h.key(KeyCode::Enter);
    assert!(text(&h).contains("select 'mine';"), "Enter keeps them");
    h.command("e!");
    h.keys("y");
    assert_eq!(text(&h), "select 'disk';\n");
}

/// A closed file tab comes back with `Space t u`, read again from its file.
#[test]
fn a_closed_file_tab_comes_back_read_again() {
    let dirs = Dirs::new("reopen");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    let tabs = h.app.tabs.len();
    h.command("e ~/work/query.sql");
    h.ctrl('w');
    assert_eq!(h.app.tabs.len(), tabs);
    std::fs::write(&file, b"select 'later';\n").unwrap();
    h.key(KeyCode::Esc);
    h.keys(" tu");
    assert_eq!(text(&h), "select 'later';\n");
    assert!(h.screen(120, 40).contains(" query.sql ×"), "{}", h.screen(120, 40));
}

/// While a file tab's text is not in its file, the status line says so, and its hints start
/// with the keys that save it (only save as for a read-only file). An outcome that is a
/// warning or an error keeps its place; a save ends it.
#[test]
fn the_status_line_says_a_file_tab_is_not_saved() {
    use datarig_tui::app::{Level, Notice};
    let dirs = Dirs::new("status");
    dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    let clean = h.status(120, 40);
    assert!(!clean.contains("Not saved") && !clean.contains("Ctrl+S save"), "{clean}");
    append(&mut h, "-- edited");
    let note = "│ Not saved to the file yet ";
    let wide = h.status(120, 40);
    assert!(wide.contains(note) && wide.contains("│ Ctrl+S save · Space f a save as a file · "), "{wide}");
    let narrow = h.status(80, 24);
    assert!(narrow.contains(note) && narrow.contains("│ Ctrl+S save"), "fits at 80x24\n{narrow}");
    h.keys("o");
    let typing = h.status(120, 40);
    assert!(typing.contains(note) && typing.contains("│ Ctrl+S save · "), "{typing}");
    h.key(KeyCode::Esc);
    // An outcome that is only information gives way; a warning or an error stays.
    h.app.status = Some(Notice::new(Msg::ConnConnected { name: "local-pg".into() }, Level::Success));
    assert!(h.status(120, 40).contains(note), "{}", h.status(120, 40));
    h.app.status = Some(Notice::new(Msg::ConnFailed { error: "timeout".into() }, Level::Error));
    let error = h.status(120, 40);
    assert!(error.contains("│ Connection failed: timeout") && error.contains("│ Ctrl+S save · "), "{error}");
    h.app.status = None;
    h.ctrl('s');
    h.app.transient = None;
    let saved = h.status(120, 40);
    assert!(!saved.contains("Not saved") && !saved.contains("Ctrl+S save"), "{saved}");
    // A read-only file is saved only as another file.
    h.app.tab_mut().doc.file.as_mut().unwrap().read_only = true;
    append(&mut h, "-- again");
    let read_only = h.status(120, 40);
    assert!(read_only.contains(note) && read_only.contains("│ Space f a save as a file · "), "{read_only}");
}

/// The screens of a file tab, its questions and the browsers, in English at 80x24 and
/// 120x40 (Korean: every translated text is in Korean).
#[cfg(unix)]
#[test]
fn file_tab_screens() {
    let scenes =
        ["clean", "unsaved", "read_only", "read_only_unsaved", "close", "conflict", "open_browser", "save_browser"];
    for scene in scenes {
        for lang in [Lang::En, Lang::Ko] {
            let dirs = Dirs::new(&format!("snap-{scene}-{lang:?}"));
            dirs.put("query.sql", b"-- monthly totals\r\nselect date_trunc('month', paid_at) as month,\r\n       sum(total_amount)\r\nfrom shop.orders\r\nwhere status = 'paid'\r\ngroup by 1 order by 1;\r\n");
            for (name, text) in [("daily.sql", "select 1;\n"), ("readme.md", "notes\n"), ("schema.sql", "-- schema\n")]
            {
                dirs.put(name, text.as_bytes());
            }
            std::fs::create_dir_all(dirs.work("archive")).unwrap();
            if scene.starts_with("read_only") {
                set_mode(&dirs.work("query.sql"), 0o444);
            }
            let cfg = config();
            let mut h = launch_in(&cfg, &dirs, lang);
            h.explore("local-pg");
            h.key(KeyCode::Enter);
            h.meta_db("local-pg", DbEvent::Connected);
            h.key(KeyCode::Tab);
            if !scene.ends_with("browser") {
                h.command("e ~/work/query.sql");
            }
            match scene {
                "unsaved" | "read_only_unsaved" | "close" | "conflict" => append(&mut h, "-- edited"),
                _ => {}
            }
            match scene {
                "close" => h.ctrl('w'),
                "conflict" => {
                    std::fs::write(dirs.work("query.sql"), b"select 'outside';\n").unwrap();
                    h.ctrl('s');
                }
                "open_browser" => {
                    h.key(KeyCode::Esc);
                    h.keys(" fo");
                }
                "save_browser" => {
                    h.key(KeyCode::Esc);
                    h.keys(" fa");
                }
                _ => {}
            }
            h.app.transient = None;
            for (w, hh) in [(80, 24), (120, 40)] {
                let name = format!("file_{scene}_{}_{w}x{hh}", if lang == Lang::En { "en" } else { "ko" });
                match lang {
                    Lang::En => insta::assert_snapshot!(name, h.draw(w, hh).backend()),
                    _ => check_localized(&name, lang, h.draw(w, hh).backend().buffer()),
                }
            }
        }
    }
}

/// A clean tab whose file is gone keeps its text as text not saved: `*`, a copy for the next
/// start, and closing asks (review).
#[test]
fn a_clean_tab_whose_file_is_gone_keeps_its_text() {
    let dirs = Dirs::new("gone-on-enter");
    let file = dirs.put("query.sql", b"select 1;\n");
    let mut h = connected(&dirs);
    h.command("e ~/work/query.sql");
    let copy = dirs.0.join("state/files").join(format!("{}.sql", h.app.tab().doc.console_id));
    h.keys("gT");
    std::fs::remove_file(&file).unwrap();
    h.keys("gt");
    assert!(h.screen(120, 40).contains("query.sql *"), "{}", h.screen(120, 40));
    assert_eq!(std::fs::read(&copy).unwrap(), b"select 1;\n", "kept for the next start");
    h.ctrl('w');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "closing asks");
}

/// A second instance asks before quitting with a file tab in conflict too (review).
#[test]
fn a_second_instance_asks_before_quitting_with_a_file_in_conflict() {
    let dirs = Dirs::new("second-conflict");
    let file = dirs.put("query.sql", b"select 1;\n");
    let cfg = config();
    let _first = launch(&cfg, &dirs);
    let mut h = launch(&cfg, &dirs);
    h.command("e ~/work/query.sql");
    append(&mut h, "select 2;");
    std::fs::write(&file, b"select 'outside';\n").unwrap();
    h.ctrl('s');
    h.key(KeyCode::Esc);
    h.command("qa");
    assert!(!h.app.quit, "asks first");
}

/// A file tab saved as a saved query (`:w <name>`) is that saved query from then on, also
/// after a restart (review).
#[test]
fn a_file_tab_saved_as_a_query_becomes_that_saved_query() {
    let dirs = Dirs::new("file-to-query");
    dirs.put("query.sql", b"select 1;\n");
    let cfg = config();
    let mut h = connected_on(&cfg, &dirs);
    h.command("e ~/work/query.sql");
    append(&mut h, "select 2;");
    h.command("w report");
    assert_eq!(h.app.tab().script(), Some("report.sql"));
    assert!(h.app.tab().doc.file.is_none(), "no file any more");
    h.command("qa");
    drop(h);
    let h = relaunch(&dirs.0.join("state"), || launch(&cfg, &dirs));
    assert!(h.app.tabs.iter().any(|t| t.script() == Some("report.sql")), "the saved query comes back");
    assert!(h.app.tabs.iter().all(|t| t.doc.file.is_none()), "not the file");
}

/// The folders of [`long_path_file`], from `~/work`.
const LONG_FOLDERS: [&str; 4] = ["quarterly-reports", "finance-and-operations", "2026-december-closing", "reviewed"];

/// A file deep in `~/work`, so that its path is longer than a line of a question.
fn long_path_file(dirs: &Dirs) -> PathBuf {
    let dir = LONG_FOLDERS.iter().fold(dirs.work(""), |d, f| d.join(f));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("monthly-revenue-totals.sql");
    std::fs::write(&file, b"select 1;\n").unwrap();
    file
}

/// A long path in a question about a file wraps at a folder separator, never inside a folder's
/// or the file's name, and the file name stays on one line: the close question and the replace
/// question.
#[test]
fn a_long_path_in_a_question_wraps_at_a_folder_separator() {
    let dirs = Dirs::new("long-path");
    long_path_file(&dirs);
    let mut h = connected(&dirs);
    h.command(&format!("e ~/work/{}/monthly-revenue-totals.sql", LONG_FOLDERS.join("/")));
    append(&mut h, "select 2;");
    h.ctrl('w');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm));
    for (w, hh) in [(80, 24), (120, 40)] {
        let screen = h.screen(w, hh);
        for name in LONG_FOLDERS.iter().chain(&["monthly-revenue-totals.sql."]) {
            assert!(screen.contains(name), "{name} whole at {w}x{hh}:\n{screen}");
        }
    }
    h.key(KeyCode::Esc);
    // Saved as a file that exists: the replace question.
    let other = dirs.work(&format!("{}/monthly-revenue-totals-copy.sql", LONG_FOLDERS.join("/")));
    std::fs::write(&other, b"select 3;\n").unwrap();
    h.command(&format!("w ~/work/{}/monthly-revenue-totals-copy.sql", LONG_FOLDERS.join("/")));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Confirm), "asks before replacing");
    let screen = h.screen(80, 24);
    for name in LONG_FOLDERS.iter().chain(&["monthly-revenue-totals-copy.sql"]) {
        assert!(screen.contains(name), "{name} whole:\n{screen}");
    }
}

/// The close question of a file with a long path, in English (pinned) and Korean (checked
/// against the catalogue): the path wraps at its folder separators.
#[cfg(unix)]
#[test]
fn long_path_question_screens() {
    for lang in [Lang::En, Lang::Ko] {
        let tag = if lang == Lang::En { "en" } else { "ko" };
        let dirs = Dirs::new(&format!("long-path-snap-{tag}"));
        long_path_file(&dirs);
        let mut h = launch_in(&config(), &dirs, lang);
        h.explore("local-pg");
        h.key(KeyCode::Enter);
        h.meta_db("local-pg", DbEvent::Connected);
        h.key(KeyCode::Tab);
        h.command(&format!("e ~/work/{}/monthly-revenue-totals.sql", LONG_FOLDERS.join("/")));
        append(&mut h, "select 2;");
        h.ctrl('w');
        h.app.transient = None;
        for (w, hh) in [(80, 24), (120, 40)] {
            assert_screen!(format!("file_close_long_path_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
        }
    }
}

/// `:e!` on a tab that has no file says so on the command line, which stays open.
#[test]
fn e_bang_on_a_tab_without_a_file_says_so() {
    let dirs = Dirs::new("reload-none");
    let mut h = connected(&dirs);
    assert!(h.app.tab().doc.file.is_none());
    h.command("e!");
    let error = h.cmdline().and_then(|c| c.error.as_ref()).map(|e| e.render(&h.app.i18n).to_string());
    let said = h.app.i18n.label(datarig_i18n::Label::FilesNoFile).to_string();
    assert_eq!(error, Some(said), "the command line says why");
}
