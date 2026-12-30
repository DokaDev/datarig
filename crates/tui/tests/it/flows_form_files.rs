//! The file fields of the profile form browse for their file in the tree dialog of the SSH key
//! file field (`flows_key_picker`): the SQLite database file and the TLS files. Every test runs
//! on a scratch folder with a home folder of its own; the user's home is never looked at (the
//! app reads `HOME` through its environment lookup, which the tests replace).

use crate::common;

use common::*;
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::ssh::{SshAuth, SshSettings};
use datarig_core::secret::MemoryStore;
use datarig_i18n::Lang;
use datarig_tui::app::Startup;
use datarig_tui::app::folder_read::Kind;
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::profiles::Field;
use datarig_tui::app::script_tree::{TreeFocus, TreeMode, TreeRow};
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A scratch folder, removed when dropped: a home folder with `data` (SQLite files and others,
/// hidden ones too), `elsewhere`, `certs` and `.ssh`, and a folder `work` beside it.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn data(&self) -> PathBuf {
        self.home().join("data")
    }

    fn work(&self) -> PathBuf {
        self.0.join("work")
    }
}

fn scratch(tag: &str) -> Scratch {
    let s = Scratch(std::env::temp_dir().join(format!("datarig-form-files-{tag}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&s.0);
    let (home, data) = (s.home(), s.data());
    for dir in
        [data.join("old"), data.join(".snapshots"), home.join("elsewhere"), home.join("certs"), home.join(".ssh")]
    {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(s.work()).unwrap();
    let files = [
        data.join("archive.db"),
        data.join("notes.md"),
        data.join("shop.db"),
        data.join("shop.db-wal"),
        data.join("shop.sqlite3"),
        data.join(".backup.db"),
        data.join("old").join("2023.db"),
        home.join("elsewhere").join("other.sqlite"),
        home.join("certs").join("ca.pem"),
        home.join("certs").join("client.crt"),
        home.join("certs").join("client.key"),
        home.join(".ssh").join("id_ed25519"),
        home.join(".ssh").join("id_ed25519.pub"),
        s.work().join("work.db"),
    ];
    for f in files {
        std::fs::write(f, "").unwrap();
    }
    s
}

/// `HOME` is `home` from now on.
fn set_home(h: &mut Harness, home: &Path) {
    let dir = home.display().to_string();
    h.app.set_env_lookup(Arc::new(move |k| (k == "HOME").then(|| dir.clone())));
}

/// The sample profiles and a SQLite one, `shop-file`, of file `path`: its form open, the File
/// field focused.
fn sqlite_form(s: &Scratch, path: Option<&Path>) -> Harness {
    let mut cfg = sample_config(None);
    cfg.connections.push(ConnectionConfig {
        name: "shop-file".into(),
        driver: "sqlite".into(),
        path: path.map(|p| p.display().to_string()),
        ..ConnectionConfig::default()
    });
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    set_home(&mut h, &s.home());
    h.explore("shop-file");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().focus_field(Field::Path);
    h
}

/// The form of the sample PostgreSQL profile `local-pg`, field `field` (Advanced) focused.
fn pg_form(s: &Scratch, field: Field) -> Harness {
    pg_form_in(s, field, Lang::En)
}

/// [`pg_form`] in `lang`.
fn pg_form_in(s: &Scratch, field: Field, lang: Lang) -> Harness {
    let cfg = sample_config(None);
    let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    set_home(&mut h, &s.home());
    h.explore("local-pg");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().focus_field(field);
    h
}

fn path_field(h: &Harness) -> String {
    h.form().path.text().to_string()
}

/// The folder the open picker shows.
fn picker_root(h: &Harness) -> PathBuf {
    let t = h.app.overlays.script_tree().expect("the picker is open");
    assert_eq!(t.mode, TreeMode::KeyFile);
    t.root.clone()
}

fn rows(h: &Harness) -> Vec<TreeRow> {
    h.app.overlays.script_tree().expect("the picker is open").rows().into_iter().map(|(r, _)| r).collect()
}

/// Select `row` with the arrows, from the first row down.
fn go_to(h: &mut Harness, row: TreeRow) {
    for _ in 0..rows(h).len() {
        h.key(KeyCode::Up);
    }
    for _ in 0..rows(h).len() {
        if h.app.overlays.script_tree().unwrap().row == row {
            return;
        }
        h.key(KeyCode::Down);
    }
    panic!("{row:?} not reached in {:?}", rows(h));
}

/// What the picker says below its filter.
fn said(h: &Harness) -> Option<String> {
    h.app.overlays.script_tree().and_then(|t| t.error.as_ref()).map(|m| h.app.i18n.msg(m).to_string())
}

fn lang_tag(l: Lang) -> &'static str {
    match l {
        Lang::En => "en",
        Lang::Ko => "ko",
        Lang::Ja => "ja",
    }
}

/// The foreground colour of the first cell of `name` on screen (followed by a blank, so a name is
/// never found inside a longer one).
fn color_of(h: &mut Harness, name: &str) -> ratatui::style::Color {
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    for y in 0..40 {
        let row = row_text(buf, y);
        if let Some(i) = row.find(&format!("{name} ")) {
            let x = datarig_tui::text::width(&row[..i]) as u16;
            return buf[(x, y)].fg;
        }
    }
    panic!("{name} not on screen:\n{}", h.screen(120, 40));
}

/// Where `text` starts on the 120x40 screen, in the first row with `on` in it.
fn find(h: &mut Harness, on: &str, text: &str) -> (u16, u16) {
    let t = h.draw(120, 40);
    let buf = t.backend().buffer();
    (0..40u16)
        .find_map(|y| {
            let row = row_text(buf, y);
            row.find(on)?;
            row.find(text).map(|i| (datarig_tui::text::width(&row[..i]) as u16, y))
        })
        .unwrap_or_else(|| panic!("{text} on a row with {on}:\n{}", h.screen(120, 40)))
}

/// A click on a button: a press and its release, past the arming delay after the form appeared.
fn click(h: &mut Harness, (x, y): (u16, u16)) {
    h.advance(std::time::Duration::from_millis(500));
    h.mouse(MouseEventKind::Down(MouseButton::Left), x + 1, y);
    h.mouse(MouseEventKind::Up(MouseButton::Left), x + 1, y);
}

/// The hint beside the `[…]` of the file field labelled `label`, as drawn at `w` x `hh`: the
/// text after the button, up to the form's border.
fn hint_of(h: &mut Harness, label: &str, w: u16, hh: u16) -> String {
    let screen = h.screen(w, hh);
    let row = screen
        .lines()
        .find(|l| l.contains(&format!(" {label} ")) && l.contains("[…]"))
        .unwrap_or_else(|| panic!("no {label} field with its […] at {w}x{hh}:\n{screen}"));
    let after = row.split_once("[…]").map_or("", |(_, a)| a);
    after.split('│').next().unwrap_or("").trim().to_string()
}

/// The form of a profile of `driver` (its TLS fields, when it has them), `field` focused, in `lang`.
fn engine_form_in(s: &Scratch, driver: &str, field: Field, lang: Lang) -> Harness {
    let mut cfg = sample_config(None);
    cfg.connections.push(ConnectionConfig {
        name: "engine".into(),
        driver: driver.into(),
        ..ConnectionConfig::test_db()
    });
    let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    set_home(&mut h, &s.home());
    h.explore("engine");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().focus_field(field);
    h
}

/// Every file field's hint is whole beside its `[…]`, at 80x24 and at 120x40 alike, on every
/// engine's form: its rule while another field has the focus (the SQLite file's says it is never
/// created), and the key that browses while it has the focus.
#[test]
fn every_file_field_hint_is_whole_at_80x24_and_120x40() {
    use datarig_i18n::{I18n, Label, Msg};
    let s = scratch("hints");
    let whole = |hint: &str, want: &str, at: &str| {
        assert!(!hint.contains('…'), "{at}: cut: {hint:?}");
        assert_eq!(hint, want, "{at}");
    };
    for lang in [Lang::En, Lang::Ja] {
        let i = I18n::new(lang);
        let tag = lang_tag(lang);
        let browse = i.msg(&Msg::FormBrowseHint { key: "Ctrl+O".into() }).to_string();
        let file_label = i.label(Label::FormFieldPath);
        let file_rule = i.label(Label::FormPathHint);
        let ca_label = i.label(Label::FormFieldTlsCa);
        let ca_rule = i.label(Label::FormTlsCaHint);
        let cert_label = i.label(Label::FormFieldTlsCert);
        let cert_rule = i.label(Label::FormTlsCertHint);
        let key_label = i.label(Label::FormFieldTlsKey);
        let key_rule = i.label(Label::FormTlsKeyHint);
        let server_key_label = i.label(Label::FormFieldServerKey);
        let server_key_rule = i.label(Label::FormServerKeyHint);
        let ssh_key_label = i.label(Label::FormFieldSshKeyFile);
        let ssh_key_rule = i.label(Label::FormSshKeyHint);
        for (w, hh) in [(80, 24), (120, 40)] {
            let mut cfg = sample_config(None);
            cfg.connections.push(ConnectionConfig {
                name: "shop-file".into(),
                driver: "sqlite".into(),
                path: None,
                ..ConnectionConfig::default()
            });
            let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
            set_home(&mut h, &s.home());
            h.explore("shop-file");
            h.keys("e");
            h.app.overlays.form_mut().unwrap().focus_field(Field::Name);
            whole(&hint_of(&mut h, &file_label, w, hh), &file_rule, &format!("SQLite {tag} {w}x{hh}"));
            h.app.overlays.form_mut().unwrap().focus_field(Field::Path);
            whole(&hint_of(&mut h, &file_label, w, hh), &browse, &format!("SQLite {tag}, focused, {w}x{hh}"));
            for driver in ["postgres", "mysql", "mariadb", "sqlserver"] {
                let files = [
                    (&*ca_label, Field::TlsCa, &*ca_rule),
                    (&*cert_label, Field::TlsCert, &*cert_rule),
                    (&*key_label, Field::TlsKey, &*key_rule),
                ];
                let mut h = engine_form_in(&s, driver, Field::SslMode, lang);
                let shown: Vec<_> = files.iter().filter(|(_, f, _)| h.form().fields().contains(f)).collect();
                assert!(!shown.is_empty(), "{driver}: no TLS file field");
                for (label, field, rule) in shown {
                    h.app.overlays.form_mut().unwrap().focus_field(Field::SslMode);
                    whole(&hint_of(&mut h, label, w, hh), rule, &format!("{driver} {tag} {label} {w}x{hh}"));
                    h.app.overlays.form_mut().unwrap().focus_field(*field);
                    whole(
                        &hint_of(&mut h, label, w, hh),
                        &browse,
                        &format!("{driver} {tag} {label}, focused, {w}x{hh}"),
                    );
                }
            }
            // MySQL's server key file (no `[…]`: it is not browsed for), where a form has it.
            for driver in ["mysql", "mariadb"] {
                let mut h = engine_form_in(&s, driver, Field::ServerKey, lang);
                if driver == "mariadb" && !h.form().fields().contains(&Field::ServerKey) {
                    continue;
                }
                let screen = h.screen(w, hh);
                let row =
                    screen.lines().find(|l| l.contains(&format!(" {server_key_label} "))).expect("the server key file");
                assert!(row.contains(&*server_key_rule) && !row.contains('…'), "{driver} {tag} {w}x{hh}: {row}");
            }
            // The SSH key file.
            let mut cfg = sample_config(None);
            cfg.connections[0].ssh = Some(SshSettings {
                enabled: true,
                host: "bastion.example.com".into(),
                user: "ec2-user".into(),
                auth: SshAuth::Key,
                ..SshSettings::default()
            });
            let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
            set_home(&mut h, &s.home());
            h.explore("local-pg");
            h.keys("e");
            h.app.overlays.form_mut().unwrap().focus_field(Field::SshHost);
            whole(&hint_of(&mut h, &ssh_key_label, w, hh), &ssh_key_rule, &format!("SSH {tag} {w}x{hh}"));
            h.app.overlays.form_mut().unwrap().focus_field(Field::SshKeyFile);
            whole(&hint_of(&mut h, &ssh_key_label, w, hh), &browse, &format!("SSH {tag}, focused, {w}x{hh}"));
        }
    }
}

/// One action browses for every file field: `form.pick_key_file` keeps its id (key maps name it)
/// and is "Browse for a file". It is there while a file field has the focus, not on another
/// field of the Basic section.
#[test]
fn one_action_browses_for_every_file_field() {
    let s = scratch("action");
    let mut h = sqlite_form(&s, None);
    let spec = datarig_tui::app::action::by_id("form.pick_key_file").expect("registered");
    assert_eq!(h.app.i18n.label(spec.label).to_string(), "Browse for a file");
    assert!((spec.when)(&h.app), "on the File field");
    h.app.overlays.form_mut().unwrap().focus_field(Field::Name);
    assert!(!(spec.when)(&h.app), "not on the name");
    h.ctrl('o');
    assert!(h.app.overlays.script_tree().is_none(), "Ctrl+O does nothing there");
}

#[test]
fn ctrl_o_on_the_sqlite_file_field_opens_the_database_file_browser() {
    let s = scratch("open");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    // At the field's folder, its file selected.
    assert_eq!(picker_root(&h), s.data());
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::File("shop.db".into()));
    let screen = h.screen(120, 40);
    assert!(screen.contains("╭ Database file "), "{screen}");
    assert!(screen.contains("~/data/"), "{screen}");
    for name in ["old/", "archive.db", "notes.md", "shop.db", "shop.db-wal", "shop.sqlite3"] {
        assert!(screen.contains(name), "{name} listed:\n{screen}");
    }
    // Hidden names wait for `.`.
    assert!(!screen.contains(".backup.db") && !screen.contains(".snapshots"), "{screen}");
}

#[test]
fn enter_on_a_file_puts_its_absolute_path_in_the_field() {
    let s = scratch("pick");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.type_text("arch");
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::File("archive.db".into()));
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.script_tree().is_none(), "the browser closed");
    // Absolute, never `~/data/archive.db`, though it is in the home folder: a SQLite path must
    // be absolute.
    let picked = s.data().join("archive.db").display().to_string();
    assert_eq!(path_field(&h), picked);
    assert_eq!(h.form().focus, Field::Path);
    assert!(!h.form().errors(|_| false).iter().any(|(f, _)| *f == Field::Path), "the field takes it");
    // Opened again: at the file's folder, on the file; `Esc` keeps the field as it is.
    h.ctrl('o');
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::File("archive.db".into()));
    h.key(KeyCode::Esc);
    assert!(h.app.overlays.script_tree().is_none() && h.app.overlays.form().is_some());
    assert_eq!(path_field(&h), picked);
    h.ctrl('s');
    assert!(h.app.overlays.form().is_none(), "saved");
    let p = h.app.profiles.iter().find(|p| p.name == "shop-file").unwrap();
    assert_eq!(p.path.as_deref(), Some(picked.as_str()));
}

#[test]
fn clicking_a_sqlite_file_picks_the_row_instead_of_the_typed_path() {
    let s = scratch("click-path");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.type_text("~/elsewhere/other.sqlite");
    let at = find(&mut h, "archive.db", "archive.db");
    click(&mut h, at);
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::File("archive.db".into()));
    click(&mut h, at);
    assert!(h.app.overlays.script_tree().is_none());
    assert_eq!(path_field(&h), s.data().join("archive.db").display().to_string());
}

#[test]
fn the_dot_shows_and_hides_hidden_files() {
    let s = scratch("hidden");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    assert_eq!(h.app.overlays.script_tree().unwrap().focus, TreeFocus::Name, "the filter has the keyboard");
    assert!(!rows(&h).contains(&TreeRow::File(".backup.db".into())));
    // In the filter `.` is typed (a path may start with it); hidden names stay out.
    h.keys(".");
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), ".");
    assert!(!rows(&h).contains(&TreeRow::File(".backup.db".into())), "{:?}", rows(&h));
    h.key(KeyCode::Backspace);
    // In the tree, `.` shows them, and hides them again.
    h.key(KeyCode::Tab);
    h.keys(".");
    let screen = h.screen(120, 40);
    assert!(screen.contains(".backup.db") && screen.contains(".snapshots/"), "{screen}");
    h.keys(".");
    assert!(!rows(&h).contains(&TreeRow::File(".backup.db".into())), "{:?}", rows(&h));
    h.keys(".");
    assert!(rows(&h).contains(&TreeRow::File(".backup.db".into())), "{:?}", rows(&h));
    // A hidden file can be picked once shown.
    go_to(&mut h, TreeRow::File(".backup.db".into()));
    h.key(KeyCode::Enter);
    assert_eq!(path_field(&h), s.data().join(".backup.db").display().to_string());
}

#[test]
fn a_typed_path_with_a_tilde_goes_to_that_folder_and_a_typed_file_is_picked() {
    let s = scratch("typed");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.type_text("~/elsewhere");
    h.key(KeyCode::Enter);
    assert_eq!(picker_root(&h), s.home().join("elsewhere"));
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), "", "the path is gone from the filter");
    assert!(rows(&h).contains(&TreeRow::File("other.sqlite".into())), "{:?}", rows(&h));
    // A file: any can be picked (the driver proves it at Test and connect), its absolute path.
    h.type_text("~/data/notes.md");
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.script_tree().is_none(), "picked");
    assert_eq!(path_field(&h), s.data().join("notes.md").display().to_string());
}

/// A relative path typed in the filter keeps its dots, `.` and `..` read from the folder shown,
/// as `cd` reads them: `../` goes up, `./` stays.
#[test]
fn a_relative_path_typed_in_the_filter_keeps_its_dots() {
    let s = scratch("relative");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.type_text("../elsewhere/other.sqlite");
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), "../elsewhere/other.sqlite");
    h.key(KeyCode::Enter);
    assert_eq!(path_field(&h), s.home().join("elsewhere").join("other.sqlite").display().to_string());
    // Opened again at that folder: `./` is the folder shown, `../` its parent.
    h.ctrl('o');
    h.type_text("./other.sqlite");
    h.key(KeyCode::Enter);
    assert_eq!(path_field(&h), s.home().join("elsewhere").join("other.sqlite").display().to_string());
    h.ctrl('o');
    h.type_text("../");
    h.key(KeyCode::Enter);
    assert_eq!(picker_root(&h), s.home());
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), "");
}

#[test]
fn database_files_stand_out_and_other_files_are_dimmed() {
    let s = scratch("look");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    // Out of the selection's way.
    go_to(&mut h, TreeRow::Folder("old".into()));
    let dim = datarig_tui::theme::DARK.fg_dim;
    for name in ["archive.db", "shop.db", "shop.sqlite3"] {
        assert_eq!(color_of(&mut h, name), datarig_tui::theme::DARK.fg, "{name}");
    }
    for name in ["notes.md", "shop.db-wal"] {
        assert_eq!(color_of(&mut h, name), dim, "{name}");
    }
}

/// `../` and the arrows move between folders, as in the key file's picker.
#[test]
fn up_and_the_arrows_move_between_folders() {
    let s = scratch("move");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    for _ in 0..8 {
        h.key(KeyCode::Up);
    }
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::Up);
    h.key(KeyCode::Enter);
    assert_eq!(picker_root(&h), s.home());
    assert_eq!(h.app.overlays.script_tree().unwrap().row, TreeRow::Folder("data".into()));
    // `→` on a folder while the filter is empty: it opens.
    h.key(KeyCode::Right);
    assert!(rows(&h).contains(&TreeRow::File("data/shop.db".into())), "{:?}", rows(&h));
    h.key(KeyCode::Left);
    assert!(!rows(&h).contains(&TreeRow::File("data/shop.db".into())), "{:?}", rows(&h));
}

#[test]
fn the_browser_starts_at_the_field_folder_else_home() {
    let s = scratch("start");
    // The field names a file: its folder, the file selected.
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    assert_eq!(picker_root(&h), s.data());
    h.key(KeyCode::Esc);
    // A folder that is gone, a path that is not absolute: the home folder.
    for text in [s.home().join("gone").join("x.db").display().to_string(), "shop.db".to_string()] {
        let f = h.app.overlays.form_mut().unwrap();
        f.path.set(&text);
        h.ctrl('o');
        assert_eq!(picker_root(&h), s.home(), "{text}");
        h.key(KeyCode::Esc);
    }
}

/// A folder whose path is too long for its row shows its end, its own name in view.
#[test]
fn a_long_folder_path_keeps_its_name_in_view() {
    let s = scratch("long");
    let deep = s.0.join("a-folder-with-a-rather-long-name").join("and-another-one-below-it").join("databases");
    std::fs::create_dir_all(&deep).unwrap();
    let mut h = sqlite_form(&s, None);
    h.app.set_launch_dir(Some(deep.clone()));
    h.ctrl('o');
    assert_eq!(picker_root(&h), deep);
    let screen = h.screen(80, 24);
    let top = screen.lines().find(|l| l.contains("▾ …")).unwrap_or_else(|| panic!("the folder shown:\n{screen}"));
    assert!(top.contains("/databases/") || top.contains("\\databases/"), "{top}");
}

/// The `[…]` beside the File field opens the browser.
#[test]
fn the_button_beside_the_file_field_opens_the_browser() {
    let s = scratch("button");
    let mut h = sqlite_form(&s, None);
    let at = find(&mut h, "File ", "[…]");
    click(&mut h, at);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    assert!(h.screen(120, 40).contains("╭ Database file "), "{}", h.screen(120, 40));
}

#[test]
fn a_tls_file_is_browsed_for_and_the_pick_fills_its_field() {
    let s = scratch("tls");
    let mut h = pg_form(&s, Field::TlsCa);
    h.ctrl('o');
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    assert!(h.screen(120, 40).contains("╭ CA file "), "{}", h.screen(120, 40));
    h.type_text("~/certs");
    h.key(KeyCode::Enter);
    assert_eq!(picker_root(&h), s.home().join("certs"));
    h.type_text("ca.");
    h.key(KeyCode::Enter);
    assert!(h.app.overlays.script_tree().is_none(), "picked");
    // These fields read `~/` as the home folder: written as the key file's is.
    assert_eq!(h.form().tls_ca.text(), "~/certs/ca.pem");
    assert_eq!(h.form().focus, Field::TlsCa);
    assert!(h.form().dsn.text().contains("sslrootcert="), "the URL follows: {}", h.form().dsn.text());
    assert!(!h.form().errors(|_| false).iter().any(|(f, _)| *f == Field::TlsCa));
}

/// Each TLS file field has its `[…]`; a click opens the browser for that field.
#[test]
fn the_button_beside_a_tls_file_field_opens_its_browser() {
    let s = scratch("tls-button");
    let mut h = pg_form(&s, Field::TlsCa);
    let at = find(&mut h, "Client key", "[…]");
    click(&mut h, at);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    assert!(h.screen(120, 40).contains("╭ Client key "), "{}", h.screen(120, 40));
    h.type_text("~/certs/client.key");
    h.key(KeyCode::Enter);
    assert_eq!(h.form().tls_key.text(), "~/certs/client.key");
    assert_eq!(h.form().focus, Field::TlsKey);
}

/// The key file's picker is as it was: hidden names are always listed, and `.` is typed.
#[test]
fn the_key_file_picker_types_a_dot_in_its_filter() {
    let s = scratch("ssh");
    let mut cfg = sample_config(None);
    cfg.connections[0].ssh = Some(SshSettings {
        enabled: true,
        host: "bastion.example.com".into(),
        user: "ec2-user".into(),
        auth: SshAuth::Key,
        ..SshSettings::default()
    });
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    set_home(&mut h, &s.home());
    h.explore("local-pg");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().focus_field(Field::SshKeyFile);
    h.ctrl('o');
    assert_eq!(picker_root(&h), s.home().join(".ssh"));
    h.type_text(".pub");
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), ".pub");
    assert!(rows(&h).contains(&TreeRow::File("id_ed25519.pub".into())), "{:?}", rows(&h));
    h.key(KeyCode::Enter);
    assert_eq!(h.form().ssh_key.text(), "~/.ssh/id_ed25519.pub");
}

/// The browser starts at the field's folder, else the folder datarig was started from, else the
/// home folder, else the root (on Windows the drive's).
#[test]
fn the_browser_starts_at_the_field_folder_else_the_launch_folder_else_home_else_the_root() {
    /// Where the browser opens with `field` in the File field.
    fn opens_at(h: &mut Harness, field: &str) -> PathBuf {
        h.app.overlays.form_mut().unwrap().path.set(field);
        h.ctrl('o');
        let root = picker_root(h);
        h.key(KeyCode::Esc);
        root
    }
    let s = scratch("order");
    let mut h = sqlite_form(&s, None);
    h.app.set_launch_dir(Some(s.work()));
    assert_eq!(opens_at(&mut h, &s.data().join("shop.db").display().to_string()), s.data());
    assert_eq!(opens_at(&mut h, &s.data().display().to_string()), s.data(), "a folder: that one");
    let gone = s.home().join("gone").join("x.db").display().to_string();
    assert_eq!(opens_at(&mut h, &gone), s.work());
    assert_eq!(opens_at(&mut h, ""), s.work());
    assert_eq!(opens_at(&mut h, "shop.db"), s.work(), "not absolute: not a folder to start at");
    h.app.set_launch_dir(Some(s.0.join("no-such-folder")));
    assert_eq!(opens_at(&mut h, &gone), s.home());
    h.app.set_launch_dir(None);
    assert_eq!(opens_at(&mut h, ""), s.home());
    // Nothing of these is there: the root of the first one tried (`/`, on Windows its drive's).
    // Its entries are faked, so no real one is read.
    let missing = s.0.join("no-home");
    set_home(&mut h, &missing);
    let top = missing.ancestors().last().unwrap().to_path_buf();
    let fake = Arc::new(FakeFs::default());
    fake.fake.lock().unwrap().insert(top.clone(), Ok(vec![("srv".into(), Kind::Folder)]));
    h.app.set_file_system(fake);
    assert_eq!(opens_at(&mut h, ""), top);
}

/// A name that is not UTF-8 text is marked, and cannot go in the field: the path written would
/// not be its own.
#[test]
fn a_name_that_is_not_utf8_is_not_picked() {
    let s = scratch("not-utf8");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    let fake = Arc::new(FakeFs::default());
    let entries = vec![("caf\u{fffd}.db".into(), Kind::NotUtf8), ("shop.db".into(), Kind::File)];
    fake.fake.lock().unwrap().insert(s.data(), Ok(entries));
    h.app.set_file_system(fake);
    let before = path_field(&h);
    h.ctrl('o');
    let screen = h.screen(120, 40);
    assert!(screen.contains("caf\u{fffd}.db (name not UTF-8)"), "{screen}");
    go_to(&mut h, TreeRow::File("caf\u{fffd}.db".into()));
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "the browser stays");
    let why = said(&h).expect("why");
    assert!(why.contains("~/data/caf\u{fffd}.db") && why.contains("not UTF-8"), "{why}");
    assert!(h.screen(120, 40).contains("can't go in the field"), "{}", h.screen(120, 40));
    h.key(KeyCode::Esc);
    assert_eq!(path_field(&h), before);
}

/// The folder shown is not UTF-8 text (the folder datarig was started from can be): nothing in
/// it can go in the field.
#[cfg(unix)]
#[test]
fn nothing_is_picked_in_a_folder_whose_path_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let s = scratch("not-utf8-dir");
    let mut h = sqlite_form(&s, None);
    let dir = s.0.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    let fake = Arc::new(FakeFs::default());
    fake.fake.lock().unwrap().insert(dir.clone(), Ok(vec![("shop.db".into(), Kind::File)]));
    h.app.set_file_system(fake);
    h.app.set_launch_dir(Some(dir.clone()));
    h.ctrl('o');
    assert_eq!(picker_root(&h), dir);
    go_to(&mut h, TreeRow::File("shop.db".into()));
    h.key(KeyCode::Enter);
    assert!(said(&h).is_some_and(|e| e.contains("not UTF-8")), "{:?}", said(&h));
    assert_eq!(path_field(&h), "");
}

/// The real file system lists a name that is not UTF-8 text as such (Linux keeps any bytes in a
/// name; the file systems of macOS and Windows refuse them).
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_listed_as_such() {
    use datarig_tui::app::folder_read::{FileSystem, RealFileSystem};
    use std::os::unix::ffi::OsStrExt;
    let s = scratch("raw-name");
    std::fs::write(s.data().join(std::ffi::OsStr::from_bytes(b"caf\xe9.db")), "").unwrap();
    let listed = RealFileSystem.list(&s.data()).unwrap();
    assert!(listed.contains(&("caf\u{fffd}.db".to_string(), Kind::NotUtf8)), "{listed:?}");
    assert!(listed.contains(&("shop.db".to_string(), Kind::File)), "{listed:?}");
}

/// The home folder of the screens: not on disk (`/home/me`; `C:\home\me` on Windows), its
/// `data` folder faked.
fn fake_home() -> PathBuf {
    if cfg!(windows) { PathBuf::from(r"C:\home\me") } else { PathBuf::from("/home/me") }
}

/// The SQLite form of the screens in `lang`: `HOME` is [`fake_home`], datarig was started in its
/// `data` folder (the entries of the plan's mock-up, and a hidden one); the File field is empty
/// and focused.
fn screens_form(lang: Lang) -> Harness {
    screens_form_on(lang).0
}

/// [`screens_form`], and the file system it reads.
fn screens_form_on(lang: Lang) -> (Harness, Arc<FakeFs>) {
    let mut cfg = sample_config(None);
    cfg.connections.push(ConnectionConfig {
        name: "shop-file".into(),
        driver: "sqlite".into(),
        ..ConnectionConfig::default()
    });
    let mut h = Harness::launched(&cfg, lang, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    set_home(&mut h, &fake_home());
    let data = fake_home().join("data");
    let entries = [
        ("old", Kind::Folder),
        ("archive.db", Kind::File),
        ("notes.md", Kind::File),
        ("shop.db", Kind::File),
        ("shop.db-wal", Kind::File),
        ("shop.sqlite3", Kind::File),
        (".backup.db", Kind::File),
    ];
    let fake = Arc::new(FakeFs::default());
    fake.fake.lock().unwrap().insert(data.clone(), Ok(entries.map(|(n, k)| (n.to_string(), k)).to_vec()));
    h.app.set_file_system(fake.clone());
    h.app.set_launch_dir(Some(data));
    h.explore("shop-file");
    h.keys("e");
    h.app.overlays.form_mut().unwrap().focus_field(Field::Path);
    (h, fake)
}

/// The SQLite file's browser and the form after a pick, in English (pinned) and Korean (checked
/// against the catalogue). The form after the pick is not pinned on Windows, where the path has
/// a drive.
#[test]
fn sqlite_file_browser_screens() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let tag = lang_tag(lang);
        for (w, hh) in [(80, 24), (120, 40)] {
            let mut h = screens_form(lang);
            h.ctrl('o');
            assert_screen!(format!("sqlite_file_browser_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
            h.type_text("shop.db");
            h.key(KeyCode::Enter);
            assert_eq!(path_field(&h), fake_home().join("data").join("shop.db").display().to_string());
            if cfg!(unix) {
                assert_screen!(format!("sqlite_file_picked_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
            }
        }
    }
}

/// The CA file's browser (a TLS file field), in English (pinned) and Korean / Japanese (checked
/// against the catalogue). Korean and Japanese are checked at 80x24, where the browser covers the
/// form's labels in both languages: at 120x40 it covers part of the wider localized ones only.
#[test]
fn tls_file_browser_screen() {
    let s = scratch("tls-screen");
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let mut h = pg_form_in(&s, Field::TlsCa, lang);
        h.app.set_launch_dir(Some(s.home().join("certs")));
        h.ctrl('o');
        for (w, hh) in [(120, 40), (80, 24)] {
            if lang == Lang::En || w == 80 {
                assert_screen!(format!("tls_file_browser_{}_{w}x{hh}", lang_tag(lang)), lang, h.draw(w, hh));
            }
        }
    }
}

// ── A new, empty database file (`n` in the database file's browser) ──────────────────────

/// The names in folder `dir`, sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// What the name prompt says is wrong with the name typed (`None`: nothing).
fn prompt_said(h: &Harness) -> Option<String> {
    h.app.overlays.name_input().and_then(|n| n.error).map(|l| h.app.i18n.label(l).to_string())
}

/// The database file's browser of `shop-file` (its file `data/shop.db`), the tree focused.
fn database_browser(s: &Scratch) -> Harness {
    let mut h = sqlite_form(s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.key(KeyCode::Tab);
    assert_eq!(h.app.overlays.script_tree().unwrap().focus, TreeFocus::Tree);
    h
}

/// `n` in the tree of the database file's browser asks for a name, saying the folder the file
/// goes into; `Enter` makes the file there, empty and named as typed (no extension added), and
/// picks it: the field gets its absolute path, as a pick does.
#[test]
fn n_in_the_database_file_browser_makes_an_empty_file_and_picks_it() {
    let s = scratch("new-db");
    let mut h = database_browser(&s);
    h.keys("n");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::NameInput), "n asks for a name");
    let screen = h.screen(120, 40);
    for text in [
        "╭ New database file ",
        "In ~/data/",
        "Name:",
        "An empty file; an existing file is never replaced.",
        "Enter create · Esc back",
    ] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }
    h.type_text("shop-2026");
    h.key(KeyCode::Enter);
    let made = s.data().join("shop-2026");
    assert_eq!(std::fs::read(&made).unwrap(), b"", "made empty, named as typed");
    assert!(h.app.overlays.name_input().is_none() && h.app.overlays.script_tree().is_none(), "picked");
    assert_eq!(path_field(&h), made.display().to_string());
    assert_eq!(h.form().focus, Field::Path);
    assert!(!h.form().errors(|_| false).iter().any(|(f, _)| *f == Field::Path), "the field takes it");
}

/// The file goes into the folder the selection stands for: a folder opened in the tree, as the
/// export tree's `n` makes its folder there.
#[test]
fn n_makes_the_file_in_the_folder_selected() {
    let s = scratch("new-db-in");
    let mut h = database_browser(&s);
    go_to(&mut h, TreeRow::Folder("old".into()));
    h.keys("n");
    assert!(h.screen(120, 40).contains("In ~/data/old/"), "{}", h.screen(120, 40));
    h.type_text("2024.db");
    h.key(KeyCode::Enter);
    let made = s.data().join("old").join("2024.db");
    assert!(made.is_file(), "made in old/");
    assert_eq!(path_field(&h), made.display().to_string());
}

/// A name that is taken, by a file or by a folder, is refused in the prompt and nothing is
/// replaced; so is a name that cannot be one file's name on every OS. `Esc` goes back to the
/// browser, and nothing was made.
#[test]
fn a_name_that_exists_or_cannot_be_a_file_name_is_refused_in_the_prompt() {
    let s = scratch("new-db-refused");
    let db = s.data().join("shop.db");
    std::fs::write(&db, b"SQLite format 3\0 and its pages").unwrap();
    let before = names_in(&s.data());
    let mut h = database_browser(&s);
    h.keys("n");
    let exists = "a file or folder with this name exists; an existing file is never replaced";
    for (typed, said) in [
        ("shop.db", exists),
        ("old", exists),
        ("", "type a name"),
        ("a/b.db", "a file name only: no / or \\ in it"),
        ("a\\b.db", "a file name only: no / or \\ in it"),
        (".", "`.` and `..` are not names"),
        ("..", "`.` and `..` are not names"),
        ("CON", "Windows reserves this name (CON, NUL, COM1, …)"),
        ("nul.db", "Windows reserves this name (CON, NUL, COM1, …)"),
        ("a<b.db", "these characters are not allowed: < > : \" \\ | ? *"),
        ("shop.db.", "no spaces around the name, and no dot at its end"),
        ("shop.db ", "no spaces around the name, and no dot at its end"),
    ] {
        h.ctrl('u');
        h.type_text(typed);
        h.key(KeyCode::Enter);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::NameInput), "{typed:?}: still asking");
        assert_eq!(prompt_said(&h).as_deref(), Some(said), "{typed:?}");
    }
    assert_eq!(std::fs::read(&db).unwrap(), b"SQLite format 3\0 and its pages", "never replaced");
    assert!(s.data().join("old").is_dir());
    h.key(KeyCode::Esc);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "Esc goes back to the browser");
    assert_eq!(names_in(&s.data()), before, "nothing was made");
}

/// A folder that cannot be written refuses the new file in the prompt; nothing is made.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_refuses_the_new_file_in_words() {
    use std::os::unix::fs::PermissionsExt;
    let s = scratch("new-db-locked");
    let mut h = database_browser(&s);
    h.keys("n");
    h.type_text("new.db");
    std::fs::set_permissions(s.data(), std::fs::Permissions::from_mode(0o555)).unwrap();
    h.key(KeyCode::Enter);
    std::fs::set_permissions(s.data(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(h.overlay_kind(), Some(OverlayKind::NameInput), "still asking");
    assert_eq!(prompt_said(&h).as_deref(), Some("the folder cannot be written"));
    assert!(!s.data().join("new.db").exists());
}

/// `n` is typed in the filter, and the browsers of other files make nothing: the TLS files'
/// tree keeps `n` free, and the key file's too.
#[test]
fn n_makes_a_file_only_in_the_tree_of_the_database_file() {
    let s = scratch("new-db-only");
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.ctrl('o');
    h.keys("n");
    assert_eq!(h.app.overlays.script_tree().unwrap().input.text(), "n", "typed in the filter");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree));
    let mut h = pg_form(&s, Field::TlsCa);
    h.ctrl('o');
    h.key(KeyCode::Tab);
    h.keys("n");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "no prompt in a TLS file's tree");
}

/// The prompt of a new database file (the plan's M8), and a name that exists refused in it, in
/// English (pinned) and Korean (checked against the catalogue).
#[test]
fn new_database_file_screens() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let tag = lang_tag(lang);
        for (w, hh) in [(80, 24), (120, 40)] {
            let (mut h, fs) = screens_form_on(lang);
            fs.refuse
                .lock()
                .unwrap()
                .insert(fake_home().join("data").join("shop.db"), std::io::ErrorKind::AlreadyExists);
            h.ctrl('o');
            h.key(KeyCode::Tab);
            h.keys("n");
            h.type_text("shop-2026.db");
            assert_screen!(format!("new_database_file_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
            h.ctrl('u');
            h.type_text("shop.db");
            h.key(KeyCode::Enter);
            assert_eq!(h.overlay_kind(), Some(OverlayKind::NameInput), "still asking");
            assert_screen!(format!("new_database_file_exists_{tag}_{w}x{hh}"), lang, h.draw(w, hh));
        }
    }
}

/// A folder that does not answer: the prompt closes and the browser says so (whether the file
/// was made is not known); one that answers with another error closes it too and says why.
#[test]
fn a_new_file_in_a_folder_that_does_not_answer_or_fails_is_said() {
    let s = scratch("new-db-slow");
    let fs = Arc::new(FakeFs::default());
    let mut h = sqlite_form(&s, Some(&s.data().join("shop.db")));
    h.app.set_file_system(fs.clone());
    h.app.set_folder_timeout(std::time::Duration::from_millis(200));
    h.ctrl('o');
    h.key(KeyCode::Tab);
    h.keys("n");
    h.type_text("slow.db");
    fs.hang.lock().unwrap().push(s.data().join("slow.db"));
    h.key(KeyCode::Enter);
    fs.release();
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "the prompt closed");
    assert!(said(&h).is_some_and(|m| m.contains("took too long")), "{:?}", said(&h));
    h.keys("n");
    h.type_text("broken.db");
    fs.refuse.lock().unwrap().insert(s.data().join("broken.db"), std::io::ErrorKind::StorageFull);
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::ScriptTree), "the prompt closed");
    let screen = h.screen(120, 40);
    assert!(screen.contains("Could not make broken.db:"), "{screen}");
    assert!(!s.data().join("broken.db").exists());
}
