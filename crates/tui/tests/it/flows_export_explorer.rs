//! The explorer's export of tables through the real `App` event path, with the fake driver and
//! real files in a scratch folder: the row menu's item and `Space r e` where they act (and why
//! not elsewhere), the dialog's tables form (preselection, the parts left out, the keys read
//! ahead, the notes, the file names), its checklist (keys and mouse), the questions before it
//! starts (files there, views), the progress view (hide, show again from the status bar and
//! `:export`, stop) and the summary; snapshots at 160x40 and 80x24, in English and Korean.

use crate::common;
use crate::flows_export_tables::{
    WAIT, answer_peek, answer_structure, ended, export_sent, feed, job_db, pump_until, read_all, rows, states,
};

use common::*;
use datarig_core::driver::structure::RelationStats;
use datarig_core::driver::{DbCommand, DbError, DbEvent, SchemaObjects};
use datarig_i18n::{Label, Lang, Msg};
use datarig_tui::app::Focus;
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::export::TableState;
use datarig_tui::app::export_form::ExportField;
use datarig_tui::app::overlay::{ConfirmAction, OverlayKind};
use datarig_tui::widgets::tree::{Group, Node};
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::path::{Path, PathBuf};

const TABLES: [&str; 12] = [
    "zz_Notes",
    "zz_a/b",
    "zz_audit_log",
    "zz_customers",
    "zz_events",
    "zz_events_2025",
    "zz_events_2026",
    "zz_notes",
    "zz_order_items",
    "zz_orders",
    "zz_products",
    "zz_stock",
];
const ROWS: [u64; 12] = [0, 0, 18_000, 5_000, 60_000, 32_000, 28_000, 0, 720_000, 240_000, 400, 400];

/// A new empty folder for a test's files.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-export-explorer-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Connected, its home a scratch folder, schema `shop` listed with twelve tables and two views
/// and open in the explorer, which has the focus.
fn shop(lang: Lang, tag: &str) -> (Harness, PathBuf) {
    let tables: Vec<String> = TABLES.iter().map(|t| t.to_string()).collect();
    shop_of(lang, tag, &tables, &ROWS)
}

/// [`shop`] with `tables` (and their `rows`) for its tables.
fn shop_of(lang: Lang, tag: &str, tables: &[String], rows: &[u64]) -> (Harness, PathBuf) {
    let home = scratch(tag);
    let mut h = Harness::connected(lang);
    let env_home = home.display().to_string();
    h.app.set_env_lookup(std::sync::Arc::new(move |k: &str| (k == "HOME").then(|| env_home.clone())));
    h.explore("local-pg");
    h.goto("shop");
    h.keys("l");
    let mut objects =
        SchemaObjects::from((tables.to_vec(), vec!["zz_city_counts".to_string(), "zz_order_totals".to_string()]));
    for (t, r) in tables.iter().zip(rows) {
        objects.stats.insert(t.clone(), RelationStats { rows: Some(*r), bytes: Some(16_384) });
    }
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.sent();
    (h, home)
}

/// The partitions of `zz_events` (the answer of the dialog's ask).
fn parts(h: &mut Harness) {
    let mut children = datarig_core::driver::Children::new();
    for p in ["zz_events_2025", "zz_events_2026"] {
        children.insert(p.to_string(), vec!["zz_events".to_string()]);
    }
    parts_are(h, children);
}

/// `children` answer the dialog's ask for the partitions.
fn parts_are(h: &mut Harness, children: datarig_core::driver::Children) {
    let id = h
        .sent()
        .into_iter()
        .find_map(|c| match c {
            DbCommand::LoadChildren { id, schema } if schema == "shop" => Some(id),
            _ => None,
        })
        .expect("the parts were asked for");
    h.meta_db("local-pg", DbEvent::Children { id, result: Ok(children) });
}

/// The structures the dialog read ahead: every table keyed but `zz_audit_log` and `zz_events`.
fn keys(h: &mut Harness, tables: &[&str]) {
    for t in tables {
        let mut s = users_structure();
        if ["zz_audit_log", "zz_events"].contains(t) {
            s.primary_key = None;
            s.unique_constraints.clear();
            s.indexes.clear();
        }
        let ev = DbEvent::Structure { schema: "shop".into(), table: t.to_string(), result: Ok(Box::new(s)) };
        h.meta_db("local-pg", ev);
    }
}

/// The explorer's cursor on the row of `node` (by kind, whatever the language).
fn cursor_on(h: &mut Harness, node: impl Fn(Node, &datarig_tui::widgets::tree::Tree) -> bool) {
    h.app.focus = Focus::Tree;
    let rows = h.app.explorer_rows();
    let i = rows
        .iter()
        .position(|r| match r.kind {
            RowKind::Node(id, n) => h.app.conns.get(id).is_some_and(|c| node(n, &c.tree)),
            _ => false,
        })
        .expect("the row");
    h.app.explorer.select(&rows, i);
}

/// The cursor on the Tables group, the Views group or object `name` of `shop`.
fn on_row(h: &mut Harness, row: &str) {
    cursor_on(h, |n, tree| match (row, n) {
        ("Tables", Node::Group(_, Group::Tables)) | ("Views", Node::Group(_, Group::Views)) => true,
        (_, Node::Object(i, g, j)) => tree.object_name(i, g, j).is_some_and(|(_, name)| name == row),
        _ => false,
    });
}

/// `Space r e` on the explorer row of `row` (see [`on_row`]), with the dialog's asks answered.
fn open_on(h: &mut Harness, row: &str) {
    on_row(h, row);
    h.keys(" re");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Export), "the dialog opened");
    parts(h);
    keys(h, &TABLES);
}

fn form(h: &Harness) -> &datarig_tui::app::export_form::ExportForm {
    h.app.overlays.export_form().expect("the dialog")
}

fn ticked(h: &Harness) -> Vec<String> {
    let t = form(h).tables.as_deref().expect("the tables form");
    t.ticked().map(|e| e.name.clone()).collect()
}

/// The screen, with the time in a default name written `YYYYMMDD-HHMMSS` and the scratch home as
/// `/home`.
fn screen(h: &mut Harness, w: u16, hh: u16, home: &Path) -> String {
    let s = h.screen(w, hh);
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(i) = rest.find('-') {
        let (head, tail) = rest.split_at(i);
        let b = tail.as_bytes();
        let stamp = head.len() >= 8
            && head.as_bytes()[head.len() - 8..].iter().all(u8::is_ascii_digit)
            && b.len() >= 7
            && b[1..7].iter().all(u8::is_ascii_digit);
        if stamp {
            out.push_str(&head[..head.len() - 8]);
            out.push_str("YYYYMMDD-HHMMSS");
            rest = &tail[7..];
        } else {
            out.push_str(head);
            out.push('-');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out.replace(&home.display().to_string(), "/home")
}

/// English snapshots of the screen at 160x40 and 80x24 (remembered for the Korean check).
fn snap_en(h: &mut Harness, name: &str, home: &Path) {
    for (w, hh) in [(160, 40), (80, 24)] {
        let full = format!("{name}_en_{w}x{hh}");
        remember_english(&full, h.draw(w, hh).backend().buffer());
        insta::assert_snapshot!(full, screen(h, w, hh, home));
    }
}

/// The localized screens of `name`, checked against the catalog.
fn check_lang(h: &mut Harness, lang: Lang, name: &str) {
    let tag = match lang {
        Lang::En => "en",
        Lang::Ko => "ko",
        Lang::Ja => "ja",
    };
    for (w, hh) in [(160, 40), (80, 24)] {
        check_localized(&format!("{name}_{tag}_{w}x{hh}"), lang, h.draw(w, hh).backend().buffer());
    }
}

fn flash(h: &Harness) -> String {
    h.app.transient.as_ref().map(|(n, _)| n.render(&h.app.i18n).to_string()).unwrap_or_default()
}

/// The open question's action.
fn asked(h: &Harness) -> Option<ConfirmAction> {
    h.app.overlays.confirm().map(|c| c.action)
}

/// Export pressed (`Enter` in the path field), and the check of the files there answered.
fn export(h: &mut Harness) {
    h.app.overlays.export_form_mut().unwrap().focus = ExportField::Path;
    h.key(KeyCode::Enter);
    let start = std::time::Instant::now();
    while form_pending(h) {
        assert!(start.elapsed() < WAIT, "the check of the files did not answer");
        h.app.pump_exports(std::time::Duration::from_millis(20));
    }
}

/// Export waits for the check of the files there.
fn form_pending(h: &Harness) -> bool {
    asked(h).is_none()
        && !h.app.tables_progress_open()
        && h.app.overlays.export_form().is_some_and(|f| f.error.is_none())
        && h.app.tables_export().is_none_or(|j| j.ended.is_some())
}

/// The path field reads `text` (`~` is the test's home folder).
fn set_path(h: &mut Harness, text: &str) {
    h.app.overlays.export_form_mut().unwrap().set_path(text);
}

#[test]
fn the_menu_offers_the_export_where_it_acts() {
    let (mut h, _) = shop(Lang::En, "menu");
    let item = |h: &mut Harness, row: &str| -> Option<(String, String)> {
        h.explore("local-pg");
        match row {
            "shop" | "local-pg" => h.goto(row),
            _ => on_row(h, row),
        }
        h.keys("  ");
        let rows = h.app.menu_rows();
        h.key(KeyCode::Esc);
        assert_eq!(h.overlay_kind(), None, "Esc closes the menu");
        rows.into_iter().map(|(l, k)| (l.to_string(), k)).find(|(l, _)| l.starts_with("Export") || l == "Show export")
    };
    assert_eq!(item(&mut h, "Tables"), Some(("Export tables…".into(), "Space r e".into())));
    assert_eq!(item(&mut h, "zz_orders").map(|i| i.0), Some("Export table…".into()));
    assert_eq!(item(&mut h, "Views").map(|i| i.0), Some("Export views…".into()));
    assert_eq!(item(&mut h, "zz_city_counts").map(|i| i.0), Some("Export view…".into()));
    assert_eq!(item(&mut h, "shop").map(|i| i.0), Some("Export tables…".into()), "a schema exports its tables");
    // A profile, a database: none; `Space r e` there says why.
    h.explore("local-pg");
    assert_eq!(item(&mut h, "local-pg"), None);
    h.keys(" re");
    assert_eq!(h.overlay_kind(), None);
    assert_eq!(flash(&h), h.app.i18n.label(Label::ExportTablesNotHere).to_string());
    // The menu's item opens the dialog, as the keys do.
    on_row(&mut h, "Views");
    h.keys("  ");
    h.menu_pick("Export views…");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Export));
    assert_eq!(ticked(&h), ["zz_city_counts", "zz_order_totals"]);
    // `:export` alone with the explorer focused: the same.
    h.key(KeyCode::Esc);
    on_row(&mut h, "zz_orders");
    h.command("export");
    assert_eq!(ticked(&h), ["zz_orders"]);
    assert_eq!(h.app.focus, Focus::Tree);
}

#[test]
fn a_schema_not_listed_yet_is_read_first() {
    let (mut h, _) = shop(Lang::En, "unlisted");
    h.explore("local-pg");
    h.goto("analytics");
    h.keys(" re");
    assert_eq!(h.overlay_kind(), None);
    assert!(h.sent().iter().any(|c| matches!(c, DbCommand::LoadObjects { schema } if schema == "analytics")));
    assert_eq!(flash(&h), "Reading the tables of analytics: export again once they are listed");
}

#[test]
fn the_dialog_preselects_leaves_parts_out_and_reads_the_keys_ahead() {
    let (mut h, home) = shop(Lang::En, "dialog");
    on_row(&mut h, "Tables");
    h.keys(" re");
    let sent = h.sent();
    let structures: Vec<&str> = sent
        .iter()
        .filter_map(|c| match c {
            DbCommand::LoadStructure { table, .. } => Some(table.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(structures, TABLES, "the keys of the ticked tables are read ahead");
    assert_eq!(ticked(&h).len(), 12);
    let notes = |h: &mut Harness| screen(h, 160, 40, Path::new("/nowhere"));
    assert!(notes(&mut h).contains("Reading the keys of 12 tables…"), "{}", notes(&mut h));
    assert!(notes(&mut h).contains("Reading which tables are partitions of others…"));
    // The parts come: those of a ticked table are left out.
    let id = sent.iter().find_map(|c| match c {
        DbCommand::LoadChildren { id, .. } => Some(*id),
        _ => None,
    });
    let mut children = datarig_core::driver::Children::new();
    for p in ["zz_events_2025", "zz_events_2026"] {
        children.insert(p.to_string(), vec!["zz_events".to_string()]);
    }
    h.meta_db("local-pg", DbEvent::Children { id: id.unwrap(), result: Ok(children) });
    assert_eq!(ticked(&h).len(), 10);
    keys(&mut h, &TABLES);
    snap_en(&mut h, "explorer_export_dialog", &home);
    let s = notes(&mut h);
    for want in [
        "10 of 12 tables ▾",
        "About 1,043,800 rows (the server's estimates).",
        "2 partitions of zz_events are left out: its file holds their rows",
        "8 read in chunks by their key; 2 have no usable key",
        "Each table is read on its own: the files may not match one moment in time.",
        "10 files, made in a new folder: zz_Notes.csv, zz_a_b.csv",
        "zz_a/b as zz_a_b.csv",
    ] {
        assert!(s.contains(want), "{want}:\n{s}");
    }
    // In Korean and Japanese.
    for (lang, tag) in [(Lang::Ko, "dialog-ko"), (Lang::Ja, "dialog-ja")] {
        let (mut k, _) = shop(lang, tag);
        open_on(&mut k, "Tables");
        check_lang(&mut k, lang, "explorer_export_dialog");
    }
}

#[test]
fn export_waits_until_the_partitions_are_known() {
    let (mut h, _home) = shop(Lang::En, "parts-wait");
    on_row(&mut h, "Tables");
    h.keys(" re");
    keys(&mut h, &TABLES);
    assert_eq!(ticked(&h).len(), 12, "the partitions are ticked until the answer comes");
    set_path(&mut h, "~/out/");
    export(&mut h);
    assert!(!h.app.tables_progress_open() && h.app.tables_export().is_none(), "nothing started");
    let (field, n) = form(&h).error.clone().expect("why not");
    assert_eq!((field, n.msg), (ExportField::Tables, Label::ExportTablesPartsWait.into()));
    let s = h.screen(160, 40);
    assert!(s.contains("Reading which tables are partitions of others: Export waits for it."), "{s}");
    // The answer comes: the wait is over, and the partitions are not exported with their table.
    parts(&mut h);
    assert!(form(&h).error.is_none(), "Export can be pressed again");
    export(&mut h);
    let tables: Vec<String> = h.app.tables_export().expect("started").tables.iter().map(|r| r.name.clone()).collect();
    assert_eq!(tables.len(), 10);
    assert!(!tables.iter().any(|t| t.starts_with("zz_events_")), "{tables:?}");
    h.app.stop_tables_export();
    pump_until(&mut h, "the end", ended);
}

#[test]
fn many_partitions_leave_every_field_in_a_small_dialog() {
    // Eight tables with long names, four partitions each.
    let parent = |i: usize| format!("zz_measurements_by_region_and_hour_{i}");
    let mut tables = Vec::new();
    let mut children = datarig_core::driver::Children::new();
    for i in 0..8 {
        tables.push(parent(i));
        for p in 0..4 {
            let part = format!("{}_p2026_{p:02}", parent(i));
            children.insert(part.clone(), vec![parent(i)]);
            tables.push(part);
        }
    }
    let rows = vec![1_000; tables.len()];
    let (mut h, home) = shop_of(Lang::En, "many-parts", &tables, &rows);
    on_row(&mut h, "Tables");
    h.keys(" re");
    parts_are(&mut h, children);
    assert_eq!(ticked(&h).len(), 8);
    let s = screen(&mut h, 80, 24, &home);
    let f = form(&h);
    for field in f.fields().into_iter().filter(|x| !x.is_button()) {
        let label = h.app.i18n.label(f.field_label(field)).to_string();
        assert!(s.contains(&format!("│ {label} ")), "{label}:\n{s}");
    }
    assert!(s.lines().any(|l| l.contains("[ Export ]") && l.contains("Cancel")), "the buttons:\n{s}");
    // The notes were cut, and say so.
    assert!(s.contains("zz_measurements_by_region_and_hour_0_p2026_02, …"), "names cut:\n{s}");
    assert!(s.lines().any(|l| l.trim_end_matches(['│', ' ']).ends_with(" …")), "lines cut:\n{s}");
    insta::assert_snapshot!("explorer_export_many_parts_en_80x24", s);
}

#[test]
fn the_checklist_ticks_with_keys_and_the_mouse() {
    let (mut h, home) = shop(Lang::En, "checklist");
    open_on(&mut h, "Tables");
    assert_eq!(form(&h).focus, ExportField::Tables);
    h.key(KeyCode::Enter);
    assert!(form(&h).tables.as_deref().unwrap().checklist.is_some(), "Enter on Tables opens the checklist");
    snap_en(&mut h, "explorer_export_checklist", &home);
    // `j` and Space: zz_a/b off; `Esc` drops it.
    h.keys("j ");
    h.key(KeyCode::Esc);
    assert!(ticked(&h).contains(&"zz_a/b".to_string()), "Esc drops the changes");
    // Again, kept with Enter.
    h.key(KeyCode::Enter);
    h.keys("j ");
    h.key(KeyCode::Enter);
    assert!(!ticked(&h).contains(&"zz_a/b".to_string()));
    assert_eq!(ticked(&h).len(), 9);
    // `/` filters; `a` ticks every row shown (a view too), again none.
    h.key(KeyCode::Enter);
    h.keys("/order");
    h.key(KeyCode::Enter);
    h.keys("a");
    h.key(KeyCode::Enter);
    assert!(ticked(&h).contains(&"zz_order_totals".to_string()), "a view ticked too: {:?}", ticked(&h));
    assert_eq!(ticked(&h).len(), 10);
    h.key(KeyCode::Enter);
    h.keys("/order");
    h.key(KeyCode::Enter);
    h.keys("a");
    h.key(KeyCode::Enter);
    assert!(!ticked(&h).iter().any(|t| t.contains("order")), "{:?}", ticked(&h));
    // A click ticks the row there.
    h.key(KeyCode::Enter);
    h.draw(160, 40);
    let c = form(&h).tables.as_deref().unwrap().checklist.as_ref().unwrap();
    let (rect, i) = c.hits[0];
    assert_eq!(i, 0, "the first row is zz_Notes");
    h.mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 2, rect.y);
    h.key(KeyCode::Enter);
    assert!(!ticked(&h).contains(&"zz_Notes".to_string()));
    for (lang, tag) in [(Lang::Ko, "checklist-ko"), (Lang::Ja, "checklist-ja")] {
        let (mut k, _) = shop(lang, tag);
        open_on(&mut k, "Tables");
        k.key(KeyCode::Enter);
        check_lang(&mut k, lang, "explorer_export_checklist");
    }
}

#[test]
fn the_wheel_moves_the_checklist_selection() {
    let tables: Vec<String> = (0..30).map(|i| format!("zz_t{i:02}")).collect();
    let (mut h, _home) = shop_of(Lang::En, "wheel", &tables, &[1_000; 30]);
    on_row(&mut h, "Tables");
    h.keys(" re");
    parts_are(&mut h, datarig_core::driver::Children::new());
    h.key(KeyCode::Enter);
    // The selection and the entries drawn (17 fit at 80x24).
    let list = |h: &Harness| {
        let c = form(h).tables.as_deref().unwrap().checklist.as_ref().unwrap();
        (c.at, c.hits.iter().map(|(_, i)| *i).collect::<Vec<_>>())
    };
    h.draw(80, 24);
    assert_eq!(list(&h), (0, (0..17).collect()));
    let (rect, _) = form(&h).tables.as_deref().unwrap().checklist.as_ref().unwrap().hits[0];
    for _ in 0..20 {
        h.mouse(MouseEventKind::ScrollDown, rect.x + 2, rect.y);
        h.draw(80, 24);
    }
    assert_eq!(list(&h), (20, (4..21).collect()), "zz_t20 selected, the rows down to it shown");
    h.mouse(MouseEventKind::ScrollUp, rect.x + 2, rect.y);
    h.draw(80, 24);
    assert_eq!(list(&h), (19, (4..21).collect()));
    // Space ticks the row the wheel selected.
    h.keys(" ");
    h.key(KeyCode::Enter);
    assert!(!ticked(&h).contains(&"zz_t19".to_string()));
}

#[test]
fn one_table_goes_to_a_file_and_ends_with_its_summary() {
    let (mut h, home) = shop(Lang::En, "one");
    open_on(&mut h, "zz_orders");
    let f = form(&h);
    assert_eq!(f.field_label(ExportField::Tables), Label::ExportFieldTable);
    assert!(f.path.text().starts_with("~/Downloads/zz_orders-") && f.path.text().ends_with(".csv"));
    snap_en(&mut h, "explorer_export_one", &home);
    let s = screen(&mut h, 160, 40, &home);
    assert!(s.contains("Reads shop.zz_orders in chunks by its key"), "{s}");
    for (lang, tag) in [(Lang::Ko, "one-ko"), (Lang::Ja, "one-ja")] {
        let (mut k, _) = shop(lang, tag);
        open_on(&mut k, "zz_orders");
        check_lang(&mut k, lang, "explorer_export_one");
    }
    // Exported to a file of the test's.
    let file = home.join("orders.csv");
    set_path(&mut h, "~/orders.csv");
    export(&mut h);
    assert!(h.app.tables_progress_open(), "the dialog shows the progress");
    answer_structure(&mut h, "zz_orders", true);
    answer_peek(&mut h, Ok(()));
    read_all(&mut h, 3);
    pump_until(&mut h, "the end", ended);
    assert!(h.app.tables_progress_open(), "the summary stays");
    snap_en(&mut h, "explorer_export_summary", &home);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "id,v\n0,r0\n1,r1\n2,r2\n");
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None, "Enter closes it");
    assert!(h.app.notices.iter().all(|n| !matches!(n.msg, Msg::ExportTablesEnded { .. })), "it was seen");
}

#[test]
fn files_there_are_replaced_only_on_y() {
    let (mut h, home) = shop(Lang::En, "replace");
    open_on(&mut h, "Tables");
    let dir = home.join("out");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["zz_orders.csv", "zz_products.csv", "zz_stock.csv"] {
        std::fs::write(dir.join(f), "keep me").unwrap();
    }
    set_path(&mut h, "~/out/");
    export(&mut h);
    assert_eq!(asked(&h), Some(ConfirmAction::TablesReplace));
    snap_en(&mut h, "explorer_export_replace", &home);
    // A key as it comes up does nothing; once seen, Enter keeps the files (back to the dialog).
    h.key(KeyCode::Char('y'));
    assert_eq!(asked(&h), Some(ConfirmAction::TablesReplace), "not armed yet");
    h.seen();
    h.key(KeyCode::Enter);
    assert_eq!((asked(&h), h.app.tables_export().is_none()), (None, true));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Export));
    // `y` replaces those: the job starts.
    export(&mut h);
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.app.tables_progress_open() && h.app.tables_exporting());
    h.app.stop_tables_export();
    pump_until(&mut h, "the end", ended);
    assert_eq!(std::fs::read_to_string(dir.join("zz_orders.csv")).unwrap(), "keep me", "stopped before it");
}

#[test]
fn views_are_read_only_once_agreed_to() {
    let (mut h, _home) = shop(Lang::En, "views");
    open_on(&mut h, "Views");
    set_path(&mut h, "~/views/");
    let s = h.screen(160, 40);
    assert!(s.contains("Asks first: 2 views are ticked"), "{s}");
    export(&mut h);
    assert_eq!(asked(&h), Some(ConfirmAction::TablesStart));
    let c = h.app.overlays.confirm().unwrap();
    assert_eq!(c.details, [Msg::ExportTablesConfirmViews { count: 2 }]);
    h.seen();
    h.key(KeyCode::Enter);
    assert_eq!((asked(&h), h.app.tables_export().is_none()), (None, true), "Enter cancels");
    export(&mut h);
    h.seen();
    h.key(KeyCode::Char('y'));
    assert!(h.app.tables_exporting());
    h.app.stop_tables_export();
}

#[test]
fn the_progress_view_hides_shows_again_and_stops() {
    let (mut h, home) = shop(Lang::En, "progress");
    open_on(&mut h, "Tables");
    // Four tables.
    h.key(KeyCode::Enter);
    h.keys("aa");
    for t in ["zz_customers", "zz_events", "zz_order_items", "zz_orders"] {
        let i = TABLES.iter().position(|x| *x == t).unwrap();
        h.app.overlays.export_form_mut().unwrap().tables.as_deref_mut().unwrap().checklist.as_mut().unwrap().ticks[i] =
            true;
    }
    h.key(KeyCode::Enter);
    set_path(&mut h, "~/out/");
    export(&mut h);
    assert!(h.app.tables_progress_open());
    // zz_customers: done; zz_events: busy; zz_order_items: running.
    answer_structure(&mut h, "zz_customers", true);
    answer_peek(&mut h, Ok(()));
    read_all(&mut h, 3);
    answer_structure(&mut h, "zz_events", false);
    answer_peek(&mut h, Ok(()));
    let (id, _, _, sink) = export_sent(&mut h);
    drop(sink);
    job_db(&mut h, DbEvent::Exported { id, result: Err(DbError::LockTimeout("lock".into())), cancelled: false });
    answer_structure(&mut h, "zz_order_items", true);
    answer_peek(&mut h, Ok(()));
    let (_, _, _, sink) = export_sent(&mut h);
    let feeder = feed(sink, 5);
    pump_until(&mut h, "the rows", |h| matches!(states(h)[2], TableState::Running { rows: 6, .. }));
    snap_en(&mut h, "explorer_export_progress", &home);
    // Esc hides it: the status bar counts on.
    h.key(KeyCode::Esc);
    assert_eq!(h.overlay_kind(), None);
    assert!(h.app.tables_exporting());
    snap_en(&mut h, "explorer_export_hidden", &home);
    let bar = h.status(80, 24);
    assert!(bar.contains("Exporting 3/4 zz_order_items · 6 rows"), "{bar}");
    // A click on it shows the view again.
    h.draw(80, 24);
    let r = h.app.layout.status_message;
    h.mouse(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y);
    assert!(h.app.tables_progress_open());
    // So do `:export` and `Space r e` from the explorer.
    h.key(KeyCode::Esc);
    h.command("export");
    assert!(h.app.tables_progress_open());
    h.key(KeyCode::Esc);
    h.keys(" re");
    assert!(h.app.tables_progress_open());
    // Ctrl+C asks; Enter keeps going.
    h.ctrl('c');
    assert_eq!(asked(&h), Some(ConfirmAction::TablesStop));
    snap_en(&mut h, "explorer_export_stop", &home);
    h.key(KeyCode::Enter);
    assert!(h.app.tables_exporting(), "Enter keeps going");
    // Stop asks too; `y` stops.
    h.app.overlays.export_form_mut().unwrap().focus = ExportField::Cancel;
    h.key(KeyCode::Enter);
    assert_eq!(asked(&h), Some(ConfirmAction::TablesStop));
    h.key(KeyCode::Char('y'));
    pump_until(&mut h, "the end", ended);
    drop(feeder.join().unwrap());
    let s = states(&h);
    assert!(matches!(s[2], TableState::Cancelled { rows: 6, .. }), "{s:?}");
    assert_eq!(s[3], TableState::NotRun);
    let screen = h.screen(160, 40);
    assert!(screen.contains("Export of shop stopped"), "{screen}");
    // Korean and Japanese: the progress view and the question.
    for (lang, tag) in [(Lang::Ko, "progress-ko"), (Lang::Ja, "progress-ja")] {
        let (mut k, _) = shop(lang, tag);
        open_on(&mut k, "zz_orders");
        set_path(&mut k, "~/o.csv");
        export(&mut k);
        answer_structure(&mut k, "zz_orders", true);
        // One table (the English screens have four): checked against the catalog alone.
        check_lang(&mut k, lang, "explorer_export_one_running");
        k.ctrl('c');
        check_lang(&mut k, lang, "explorer_export_one_stop");
        k.seen();
        k.key(KeyCode::Char('y'));
        pump_until(&mut k, "the end", ended);
    }
}

#[test]
fn an_export_that_ends_hidden_says_so() {
    let (mut h, _) = shop(Lang::En, "hidden-end");
    open_on(&mut h, "zz_orders");
    set_path(&mut h, "~/o.csv");
    export(&mut h);
    h.key(KeyCode::Esc);
    answer_structure(&mut h, "zz_orders", true);
    answer_peek(&mut h, Err("permission denied for table zz_orders".into()));
    pump_until(&mut h, "the end", ended);
    assert!(h.app.notices.iter().any(|n| matches!(n.msg, Msg::ExportTablesEnded { .. })), "said in the Messages");
    assert!(h.app.tables_status_shown());
    // The summary shows again from the status bar until the next export.
    h.draw(160, 40);
    let r = h.app.layout.status_message;
    h.mouse(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y);
    assert!(h.app.tables_progress_open());
    let s = h.screen(160, 40);
    assert!(s.contains("permission denied for table zz_orders"), "{s}");
}

#[test]
fn a_summary_not_seen_shows_from_the_keys_before_a_new_export() {
    let (mut h, _) = shop(Lang::En, "unseen");
    open_on(&mut h, "zz_orders");
    set_path(&mut h, "~/o.csv");
    export(&mut h);
    h.key(KeyCode::Esc);
    answer_structure(&mut h, "zz_orders", true);
    answer_peek(&mut h, Err("permission denied for table zz_orders".into()));
    pump_until(&mut h, "the end", ended);
    assert!(!h.app.tables_progress_open());
    // `:export` from the explorer shows the summary first, not a new dialog.
    h.command("export");
    assert!(h.app.tables_progress_open(), "the summary");
    let s = h.screen(160, 40);
    assert!(s.contains("permission denied for table zz_orders"), "{s}");
    // Seen and closed: the next `Space r e` opens the dialog for the row.
    h.key(KeyCode::Esc);
    assert!(!h.app.tables_progress_open());
    h.keys(" re");
    assert!(form(&h).tables.as_deref().is_some_and(|t| !t.in_progress()), "a new export's dialog");
}

#[test]
fn the_stop_question_follows_the_job_and_goes_when_it_ends() {
    let (mut h, _) = shop(Lang::En, "stop-follows");
    open_on(&mut h, "zz_orders");
    set_path(&mut h, "~/o.csv");
    export(&mut h);
    answer_structure(&mut h, "zz_orders", true);
    answer_peek(&mut h, Ok(()));
    let (id, _, _, sink) = export_sent(&mut h);
    let feeder = feed(sink, 5);
    pump_until(&mut h, "the rows", |h| matches!(states(h)[0], TableState::Running { rows: 6, .. }));
    h.ctrl('c');
    let text = |h: &Harness| h.app.i18n.msg(&h.app.overlays.confirm().unwrap().text).to_string();
    assert!(text(&h).contains("keeps the 6 rows"), "{}", text(&h));
    // The job goes on under the question: what it says follows.
    let sink = feeder.join().unwrap();
    sink.blocking_send(datarig_core::driver::ExportBatch::Rows(rows(6, 5))).unwrap();
    // After the writer's progress interval, one more: it says how far it got.
    std::thread::sleep(std::time::Duration::from_millis(400));
    sink.blocking_send(datarig_core::driver::ExportBatch::Rows(rows(11, 1))).unwrap();
    pump_until(&mut h, "more rows", |h| matches!(states(h)[0], TableState::Running { rows: 12, .. }));
    assert!(text(&h).contains("keeps the 12 rows"), "{}", text(&h));
    // The job ends: nothing is left to stop, and the question goes.
    drop(sink);
    let last = rows(11, 1).pop();
    job_db(
        &mut h,
        DbEvent::Exported {
            id,
            result: Ok(datarig_core::driver::ExportRead { rows: 12, last, complete: true }),
            cancelled: false,
        },
    );
    pump_until(&mut h, "the end", ended);
    assert_eq!(asked(&h), None, "the question went with the job");
}
