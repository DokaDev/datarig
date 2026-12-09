//! Tab titles when the tab bar is full (#859): the schema goes first (unless another open tab
//! has the same name), then the kind becomes a short tag, then the names are cut in their
//! middle, and only then the bar scrolls. The active tab keeps its whole title, and the names
//! take the room there is.

use crate::common;

use common::*;
use datarig_core::config::IconsSetting;
use datarig_core::driver::ddl::DdlObject;
use datarig_core::query::{Filter, TableName};
use datarig_i18n::Lang;
use datarig_tui::app::TabKind;
use datarig_tui::app::table_query::TableQuery;
use datarig_tui::app::tabs::{DdlTab, FileDoc, RelationsTab, TableRef};
use datarig_tui::widgets::editor::Editor;
use std::path::PathBuf;

/// One tab of a test set.
#[derive(Clone, Copy)]
enum T {
    Console,
    Table(&'static str, &'static str),
    /// A table tab whose rows are filtered.
    Filtered(&'static str, &'static str),
    Ddl(&'static str, &'static str),
    Relations(&'static str, &'static str),
    Monitor,
    File(&'static str),
    Script(&'static str),
}

fn table(schema: &str, name: &str) -> TableRef {
    TableRef { schema: schema.into(), name: name.into() }
}

/// A connected harness with `tabs` open after its first console (which is the first of them,
/// a `T::Console`), the last one active.
fn with_tabs(tabs: &[T]) -> Harness {
    let mut h = Harness::connected(Lang::En);
    let profile = h.app.tab().profile;
    for t in &tabs[1..] {
        let kind = match t {
            T::Console => TabKind::Console,
            T::Table(..) | T::Filtered(..) => TabKind::Table,
            T::Ddl(..) => TabKind::Ddl,
            T::Relations(..) => TabKind::Relations,
            T::Monitor => TabKind::Monitor,
            T::File(_) => TabKind::File,
            T::Script(_) => TabKind::Script,
        };
        h.app.tabs.open(kind, profile, Editor::new(""));
        let doc = &mut h.app.tab_mut().doc;
        match *t {
            T::Console | T::Monitor => {}
            T::Table(s, n) => doc.table = Some(table(s, n)),
            T::Filtered(s, n) => {
                doc.table = Some(table(s, n));
                let mut q = TableQuery::new(TableName { database: None, schema: s.into(), name: n.into() });
                let mut shown = q.draft.clone();
                shown.filter = Some(Filter { text: "id = 42".into(), recognised: None });
                q.shown = Some(shown);
                doc.table_query = Some(Box::new(q));
            }
            T::Ddl(s, n) => doc.ddl = Some(DdlTab::new(DdlObject::Relation { schema: s.into(), name: n.into() })),
            T::Relations(s, n) => doc.relations = Some(RelationsTab::new(table(s, n))),
            T::File(name) => doc.file = Some(FileDoc::new(PathBuf::from(format!("/no/such/dir/{name}")), "")),
            T::Script(path) => doc.script = Some(path.into()),
        }
    }
    h
}

/// The tab bar's row at `w` columns (right of the explorer when it is shown). A bar narrower
/// than the smallest screen is drawn right of an explorer that takes the rest of 100 columns.
fn bar(h: &mut Harness, w: u16) -> String {
    let total = if w < 80 {
        h.app.explorer.hidden = false;
        h.app.explorer.width = Some(100 - w);
        100
    } else {
        w
    };
    let row = h.screen(total, 24).lines().next().unwrap().to_string();
    match row.split_once('╮') {
        Some((_, bar)) => bar.to_string(),
        None => row,
    }
}

fn hidden(tabs: &[T]) -> Harness {
    let mut h = with_tabs(tabs);
    h.app.explorer.hidden = true;
    h
}

const FIVE: [T; 5] = [
    T::Console,
    T::Console,
    T::Table("shop", "customers"),
    T::Table("shop", "order_items"),
    T::Table("shop", "orders"),
];

#[test]
fn the_schema_goes_first_and_the_active_tab_keeps_it() {
    let mut h = hidden(&FIVE);
    assert_eq!(bar(&mut h, 84), " 1 console 1 ×  2 console 2 ×  3 customers ×  4 order_items ×  5 shop.orders ×  +   ");
}

#[test]
fn then_the_kind_becomes_a_short_tag() {
    let mut h = hidden(&FIVE);
    assert_eq!(bar(&mut h, 80), " 1 con 1 ×  2 con 2 ×  3 customers ×  4 order_items ×  5 shop.orders ×  +       ");
    let mut h = hidden(&[
        T::Console,
        T::Relations("shop", "orders"),
        T::Monitor,
        T::Ddl("shop", "users"),
        T::Table("shop", "customers"),
        T::Relations("shop", "users"),
    ]);
    assert_eq!(
        bar(&mut h, 101),
        " 1 con 1 ×  2 rel orders ×  3 mon local-pg ×  4 DDL users ×  5 customers ×  6 relations · users ×  + "
    );
}

#[test]
fn then_the_names_are_cut_in_their_middle_to_the_room_there_is() {
    let mut h = hidden(&FIVE);
    assert_eq!(bar(&mut h, 70), " 1 con 1 ×  2 con 2 ×  3 cust…ers ×  4 orde…ems ×  5 shop.orders ×  + ");
    // One more column: the first name cut takes it (whole again), no blank column is left.
    assert_eq!(bar(&mut h, 71), " 1 con 1 ×  2 con 2 ×  3 customers ×  4 orde…ems ×  5 shop.orders ×  + ");
    // Then the next one takes the next column.
    assert_eq!(bar(&mut h, 72), " 1 con 1 ×  2 con 2 ×  3 customers ×  4 orde…tems ×  5 shop.orders ×  + ");
}

#[test]
fn only_then_the_bar_scrolls_and_its_tabs_take_the_room() {
    let mut h = hidden(&FIVE);
    assert_eq!(bar(&mut h, 60), "‹ 3 customers ×  4 order_items ×  5 shop.orders ×         + ");
}

#[test]
fn tabs_of_one_name_keep_their_schemas() {
    let mut h = hidden(&[
        T::Console,
        T::Table("shop", "orders"),
        T::Table("archive", "orders"),
        T::Table("shop", "users"),
        T::Table("shop", "customers"),
    ]);
    assert_eq!(bar(&mut h, 82), " 1 con 1 ×  2 shop.orders ×  3 archive.orders ×  4 users ×  5 shop.customers ×  + ");
}

#[test]
fn a_wide_name_is_cut_at_whole_characters() {
    let mut h = hidden(&[T::Console, T::Console, T::Table("shop", "주문_상세_내역"), T::Table("shop", "orders")]);
    assert_eq!(bar(&mut h, 56), " 1 con 1 ×  2 con 2 ×  3 주문…역 ×  4 shop.orders ×  +  ");
}

#[test]
fn a_filtered_table_is_marked_apart_from_unsaved_text() {
    let mut h = hidden(&[T::Console, T::Filtered("shop", "customers"), T::File("report.sql")]);
    h.app.tab_mut().doc.conflict = true;
    let line = bar(&mut h, 120);
    assert!(line.contains(" 2 shop.customers = × "), "{line}");
    assert!(line.contains(" 3 report.sql * × "), "{line}");
    h.app.icons = IconsSetting::On;
    let line = bar(&mut h, 120);
    assert!(line.contains(" 2 \u{f0ce} shop.customers \u{f0b0} × "), "{line}");
}

#[test]
fn with_icons_on_the_short_kind_is_the_glyph_where_there_is_one() {
    let mut h = hidden(&[
        T::Console,
        T::Console,
        T::Table("shop", "customers"),
        T::Relations("shop", "orders"),
        T::Ddl("shop", "orders"),
        T::Ddl("shop", "order_items"),
    ]);
    h.app.icons = IconsSetting::On;
    let line = bar(&mut h, 100);
    assert!(
        line.starts_with(" 1 con 1 ×  2 con 2 ×  3 \u{f0ce} customers ×  4 rel orders ×  5 \u{f121} orders ×  6 \u{f121} shop.order_items × "),
        "{line}"
    );
}

/// The mixed set of the snapshots: consoles, tables (one filtered), DDL, Relations, Monitor, a
/// file and a saved query.
const MIXED: [T; 10] = [
    T::Console,
    T::Console,
    T::Table("shop", "orders"),
    T::Table("shop", "order_items"),
    T::Filtered("shop", "customers"),
    T::Ddl("shop", "orders"),
    T::Relations("shop", "orders"),
    T::Monitor,
    T::File("report.sql"),
    T::Script("reports/daily_sales.sql"),
];

const RELATIONS: [T; 10] = [
    T::Console,
    T::Relations("shop", "orders"),
    T::Relations("shop", "order_items"),
    T::Relations("shop", "customers"),
    T::Relations("shop", "products"),
    T::Relations("shop", "users"),
    T::Relations("shop", "shipments"),
    T::Relations("shop", "payments"),
    T::Relations("shop", "invoices"),
    T::Relations("shop", "addresses"),
];

/// The bar of the first 4, 6 and 10 tabs of `set` (the last one active), at 80 and 120 columns,
/// with the explorer shown and hidden, icons off and on.
fn bars(set: &[T]) -> String {
    let mut out = String::new();
    for icons in [IconsSetting::Off, IconsSetting::On] {
        for n in [4, 6, 10] {
            for explorer in [true, false] {
                for w in [80, 120] {
                    let mut h = with_tabs(&set[..n]);
                    h.app.icons = icons;
                    h.app.explorer.hidden = !explorer;
                    let icons = if icons == IconsSetting::On { "on " } else { "off" };
                    let e = if explorer { "E" } else { " " };
                    out.push_str(&format!("{n:>2} {w} {e} {icons} |{}|\n", bar(&mut h, w)));
                }
            }
        }
    }
    out
}

#[test]
fn tab_titles_mixed() {
    insta::assert_snapshot!(bars(&MIXED));
}

#[test]
fn tab_titles_relations() {
    insta::assert_snapshot!(bars(&RELATIONS));
}
