//! `e` in a Relations tab: the export dialog writes the links as Mermaid or D2 to the clipboard
//! (the memory clipboard here) or to a new file (in a scratch folder), says what the export
//! holds, and warns before an export Mermaid's default limits refuse. Nothing is sent to the
//! server.

use crate::common;

use common::*;
use datarig_core::driver::DbEvent;
use datarig_core::driver::keys::{
    Collation, KeyCatalog, KeyKind, KeySets, Link, LinkState, LinkTarget, Links, TypesAlike,
};
use datarig_i18n::Lang;
use datarig_tui::app::export_form::ExportField;
use datarig_tui::app::overlay::ConfirmAction;
use datarig_tui::app::overlay::OverlayKind;
use ratatui::crossterm::event::KeyCode;
use std::path::PathBuf;
use std::time::Duration;

/// Table `id` with columns `names`, the first its primary key, every one `NOT NULL`.
fn table(k: &mut KeyCatalog, id: u32, schema: &str, name: &str, names: &[&str]) {
    k.add_table(id, schema, name, names.iter().enumerate().map(|(i, c)| (i as i16 + 1, c.to_string())));
    for n in 1..=names.len() as i16 {
        k.set_not_null(id, n, true);
        k.set_collation(id, n, Collation::None);
    }
    k.mark(id, &[1], KeyKind::Primary);
    k.set_key_sets(id, KeySets { primary: Some(vec![1]), unique: Vec::new() });
}

fn fk(k: &mut KeyCatalog, links: &mut Vec<Link>, name: &str, from: u32, column: i16, to: u32) {
    k.mark(from, &[column], KeyKind::Foreign);
    let target = LinkTarget::Id { table: to, columns: vec![1] };
    links.push(Link {
        name: Some(name.into()),
        table: from,
        columns: vec![column],
        target,
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    });
}

/// Orders reference users and addresses; addresses reference users.
fn shop() -> KeyCatalog {
    let (mut k, mut links) = (KeyCatalog::default(), Vec::new());
    table(&mut k, 1, "shop", "users", &["id", "email"]);
    table(&mut k, 2, "shop", "orders", &["id", "user_id", "address_id"]);
    table(&mut k, 3, "shop", "addresses", &["id", "user_id"]);
    fk(&mut k, &mut links, "orders_user_id_fk", 2, 2, 1);
    fk(&mut k, &mut links, "orders_address_fk", 2, 3, 3);
    fk(&mut k, &mut links, "addresses_user_id_fk", 3, 2, 1);
    k.set_links(Links::Read(links));
    k
}

/// One table that 501 tables reference: one link more than Mermaid draws.
fn hub() -> KeyCatalog {
    let (mut k, mut links) = (KeyCatalog::default(), Vec::new());
    table(&mut k, 1, "big", "hub", &["id"]);
    for i in 0..501 {
        table(&mut k, 100 + i, "big", &format!("t{i:03}"), &["id", "hub_id"]);
        fk(&mut k, &mut links, &format!("t{i:03}_hub_fk"), 100 + i, 2, 1);
    }
    k.set_links(Links::Read(links));
    k
}

fn open_with(k: KeyCatalog, name: &str) -> Harness {
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Keys(Ok(k)));
    h.command(&format!("relations {name}"));
    h.sent();
    assert!(h.app.tab().is_relations());
    h
}

/// `e`, the dialog opened.
fn export(h: &mut Harness) {
    h.keys("e");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Export), "the dialog opened");
}

/// Move the focus to `field`.
fn to(h: &mut Harness, field: ExportField) {
    for _ in 0..10 {
        if h.app.overlays.export_form().is_some_and(|f| f.focus == field) {
            return;
        }
        h.key(KeyCode::Down);
    }
    panic!("no field {field:?}");
}

/// The screen, the time in the default file name written `YYYYMMDD-HHMMSS`.
fn screen(h: &mut Harness, w: u16, hgt: u16) -> String {
    let s = h.screen(w, hgt);
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(i) = rest.find("-relations-") {
        let cut = i + "-relations-".len();
        out.push_str(&rest[..cut]);
        rest = &rest[cut..];
        if rest.len() >= 15
            && rest.as_bytes()[..15]
                .iter()
                .enumerate()
                .all(|(j, b)| if j == 8 { *b == b'-' } else { b.is_ascii_digit() })
        {
            out.push_str("YYYYMMDD-HHMMSS");
            rest = &rest[15..];
        }
    }
    out.push_str(rest);
    out
}

/// A new empty folder for a test's files.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-relations-export-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn e_copies_mermaid_to_the_clipboard() {
    let mut h = open_with(shop(), "shop.orders");
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    export(&mut h);
    let s = screen(&mut h, 120, 40);
    assert!(s.contains("This table and its neighbours (shop.orders)"), "{s}");
    assert!(s.contains("3 tables · 3 links · 0 tables you cannot see or that are missing"), "{s}");
    to(&mut h, ExportField::To);
    h.key(KeyCode::Right);
    assert!(!h.app.overlays.export_form().unwrap().fields().contains(&ExportField::Path), "no file to name");
    to(&mut h, ExportField::Export);
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None, "the dialog closed");
    let text = clip.last().expect("copied");
    assert!(text.starts_with("erDiagram\n"), "{text}");
    assert!(text.contains("  \"shop.users\" ||--o{ \"shop.orders\" : \"orders_user_id_fk\"\n"), "{text}");
    assert!(h.status(120, 40).contains("Copied the relations as Mermaid, 3 links"));
    assert!(h.sent().is_empty(), "nothing is sent");
}

#[test]
fn e_writes_d2_to_a_new_file_and_never_replaces_one() {
    let home = scratch("d2");
    let mut h = open_with(shop(), "shop.orders");
    let env_home = home.display().to_string();
    h.app.set_env_lookup(std::sync::Arc::new(move |k: &str| (k == "HOME").then(|| env_home.clone())));
    export(&mut h);
    let made = h.app.overlays.export_form().unwrap().path.text().to_string();
    assert!(made.starts_with("~/Downloads/") && made.contains("-relations-") && made.ends_with(".mmd"), "{made}");
    // Mermaid, Markdown with Mermaid, D2: the file name follows.
    to(&mut h, ExportField::Format);
    h.key(KeyCode::Right);
    h.key(KeyCode::Right);
    let named = h.app.overlays.export_form().unwrap().path.text().to_string();
    assert_eq!(named, made.replace(".mmd", ".d2"));
    // Every schema, every column.
    to(&mut h, ExportField::Tables);
    h.key(KeyCode::Right);
    h.key(KeyCode::Right);
    to(&mut h, ExportField::Columns);
    h.key(KeyCode::Left);
    to(&mut h, ExportField::Path);
    h.ctrl('u');
    let file = home.join("shop.d2");
    h.type_text(&file.display().to_string());
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None, "the dialog closed; the file is written behind");
    pump_until(&mut h, "the file", |h| !h.app.exporting(h.app.tab().id));
    let text = std::fs::read_to_string(&file).unwrap();
    // The types completion read (the test catalogue has `users` and `orders` but `address_id`):
    // the others are said, never guessed.
    assert!(text.starts_with("# Column types were not loaded for 2 tables"), "{text}");
    assert!(text.contains("    user_id: bigint {constraint: foreign-key}\n    address_id: unknown"), "{text}");
    assert!(text.contains("shop.orders.user_id -> shop.users.id: orders_user_id_fk\n"), "{text}");
    assert!(h.status(120, 40).contains("Wrote the relations as D2, 3 links"));
    // A file in the way: asked, as a result export asks; Enter keeps it.
    std::fs::write(&file, "mine").unwrap();
    let again = |h: &mut Harness| {
        export(h);
        to(h, ExportField::Path);
        h.ctrl('u');
        h.type_text(&file.display().to_string());
        h.key(KeyCode::Enter);
        pump_until(h, "the question", |h| h.overlay_kind() == Some(OverlayKind::Confirm));
        assert_eq!(h.app.overlays.confirm().map(|c| c.action), Some(ConfirmAction::ExportReplace));
        h.draw(120, 40);
        h.advance(Duration::from_secs(1));
    };
    again(&mut h);
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine", "Enter keeps the file");
    assert!(h.status(120, 40).contains("the file is kept"), "{}", h.status(120, 40));
    assert!(!h.app.exporting(h.app.tab().id));
    // `y` replaces it.
    again(&mut h);
    h.key(KeyCode::Char('y'));
    pump_until(&mut h, "the file", |h| !h.app.exporting(h.app.tab().id));
    assert!(std::fs::read_to_string(&file).unwrap().starts_with("erDiagram\n"), "replaced (Mermaid by default)");
    assert!(h.sent().is_empty(), "nothing is sent");
}

/// The default file goes to the home folder when `~/Downloads` is missing, as a result
/// export's does; no folder is made.
#[test]
fn the_default_file_goes_home_without_downloads() {
    let home = scratch("home");
    let mut h = open_with(shop(), "shop.orders");
    let env_home = home.display().to_string();
    h.app.set_env_lookup(std::sync::Arc::new(move |k: &str| (k == "HOME").then(|| env_home.clone())));
    export(&mut h);
    let made = h.app.overlays.export_form().unwrap().path.text().to_string();
    to(&mut h, ExportField::Export);
    h.key(KeyCode::Enter);
    pump_until(&mut h, "the file", |h| !h.app.exporting(h.app.tab().id));
    assert!(!home.join("Downloads").exists(), "no folder is made");
    let file = home.join(made.trim_start_matches("~/Downloads/"));
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    assert!(text.starts_with("erDiagram\n"), "{text}");
    let said = h.app.tab().status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default();
    assert!(said.ends_with(&format!("to {}", file.display())), "{said}");
}

/// Pump the export writers' events until `done`.
fn pump_until(h: &mut Harness, what: &str, done: impl Fn(&Harness) -> bool) {
    let start = std::time::Instant::now();
    while !done(h) {
        assert!(start.elapsed() < Duration::from_secs(10), "waited for {what}");
        h.app.pump_exports(Duration::from_millis(50));
    }
}

#[test]
fn mermaids_limits_are_warned_with_both_numbers() {
    let mut h = open_with(hub(), "big.hub");
    export(&mut h);
    let s = screen(&mut h, 120, 40);
    assert!(s.contains("Mermaid draws at most 500 links"), "{s}");
    assert!(s.contains("This export has 501 links"), "{s}");
    insta::assert_snapshot!("relations_export_limits_en_120x40", s);
    insta::assert_snapshot!("relations_export_limits_en_80x24", screen(&mut h, 80, 24));
    // D2 has no such limit.
    to(&mut h, ExportField::Format);
    h.key(KeyCode::Right);
    h.key(KeyCode::Right);
    assert!(!screen(&mut h, 120, 40).contains("Mermaid draws at most"));
}

#[test]
fn snapshots_of_the_dialog() {
    let mut h = open_with(shop(), "shop.orders");
    export(&mut h);
    insta::assert_snapshot!("relations_export_en_120x40", screen(&mut h, 120, 40));
    insta::assert_snapshot!("relations_export_en_80x24", screen(&mut h, 80, 24));
}

/// The keys read again without the focused table's link: the view shows the start focused, and
/// the export's first scope is the start's too, not the table the view no longer shows.
#[test]
fn the_export_scope_follows_the_focus_shown() {
    let mut h = open_with(shop(), "shop.orders");
    h.keys("h");
    let b = h.app.relations_boxes().expect("cards and lines");
    let focused = b.layout.cards[b.focus].title.clone();
    assert_ne!(focused, "orders", "a neighbour focused");
    export(&mut h);
    assert!(screen(&mut h, 120, 40).contains(&format!("This table and its neighbours (shop.{focused})")));
    h.key(KeyCode::Esc);
    assert_eq!(h.overlay_kind(), None);
    // Read again: `orders` references nothing now.
    let mut k = shop();
    let kept = match k.links() {
        Links::Read(links) => links.iter().filter(|l| l.table != 2).cloned().collect(),
        Links::NotRead => Vec::new(),
    };
    k.set_links(Links::Read(kept));
    h.db(DbEvent::Keys(Ok(k)));
    let b = h.app.relations_boxes().expect("the start's card");
    assert_eq!(b.layout.cards[b.focus].title, "orders", "the start shows focused");
    export(&mut h);
    let s = screen(&mut h, 120, 40);
    assert!(s.contains("This table and its neighbours (shop.orders)"), "{s}");
}
