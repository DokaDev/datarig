use super::{Cell, Half, NAME_MIN, Part, PartKind, TabHit, drag_window, mend, name_caps, put_tab, window};
use ratatui::style::Style;

#[test]
fn window_keeps_the_active_tab_and_fills_the_room() {
    let w = [10, 10, 10, 10, 10];
    assert_eq!(window(&w, 0, 25), (0, 1));
    assert_eq!(window(&w, 4, 25), (3, 4));
    assert_eq!(window(&w, 2, 30), (1, 3));
    // A tab wider than the room is shown alone (and clipped when drawn).
    assert_eq!(window(&[40, 5], 0, 20), (0, 0));
    assert_eq!(window(&w, 2, 50), (0, 4));
}

#[test]
fn a_dragged_tab_scrolls_the_bar_one_tab_at_a_time() {
    // Ten tabs of 10 columns, room for four.
    let widths = [10; 10];
    assert_eq!(drag_window(&widths, 2, 0, 40), (0, 3), "in view: the bar stays");
    assert_eq!(drag_window(&widths, 4, 0, 40), (1, 4), "one past the right end: one tab");
    assert_eq!(drag_window(&widths, 5, 1, 40), (2, 5));
    assert_eq!(drag_window(&widths, 9, 6, 40), (6, 9));
    assert_eq!(drag_window(&widths, 5, 6, 40), (5, 8), "one past the left end: one tab");
    assert_eq!(drag_window(&widths, 0, 9, 40), (0, 3));
    assert_eq!(drag_window(&widths, 3, 42, 40), (3, 6), "a first tab that is gone");
}

fn plain(text: &str) -> Vec<Part> {
    vec![Part { text: text.to_string(), style: Style::new(), kind: PartKind::Plain }]
}

/// The symbols of a line (`.` for a column nothing was drawn on, `|` for a wide character's
/// second column).
fn symbols(line: &[Option<Cell>]) -> String {
    line.iter()
        .map(|c| match c {
            None => ".".to_string(),
            Some(c) if c.half == Half::Right => "|".to_string(),
            Some(c) => c.symbol.clone(),
        })
        .collect()
}

#[test]
fn a_tab_drawn_over_another_never_leaves_half_a_wide_character() {
    // Six wide characters (Hangul syllables) over twelve columns.
    let wide = "\u{AC00}\u{B098}\u{B2E4}\u{B77C}\u{B9C8}\u{BC14}";
    let mut line = vec![None; 12];
    put_tab(&mut line, 0, 12, 0, &plain(wide), 0, None);
    assert_eq!(symbols(&line), "\u{AC00}|\u{B098}|\u{B2E4}|\u{B77C}|\u{B9C8}|\u{BC14}|");
    // A tab drawn from the second column of one to the first of another: both are cut whole.
    put_tab(&mut line, 0, 12, 3, &plain("abc"), 1, None);
    mend(&mut line);
    assert_eq!(symbols(&line), "\u{AC00}| abc\u{B77C}|\u{B9C8}|\u{BC14}|");
    assert_eq!(line[2].as_ref().map(|c| c.hit), Some(TabHit::Tab(0)), "the blank left is still the tab's");
    assert_eq!(line[3].as_ref().map(|c| c.hit), Some(TabHit::Tab(1)));
    // A wide character over two narrow ones, and the end of a tab cut off at the left edge.
    let mut line = vec![None; 6];
    put_tab(&mut line, 10, 16, 10, &plain("abcdef"), 0, None);
    put_tab(&mut line, 10, 16, 9, &plain("\u{AC00}\u{B098}"), 1, None);
    mend(&mut line);
    assert_eq!(symbols(&line), " \u{B098}|def", "the first one's left half is off the bar");
    // Cut at the right edge: shortened with `…` at a whole character.
    let mut line = vec![None; 4];
    put_tab(&mut line, 0, 4, 0, &plain("a\u{AC00}\u{B098}"), 0, None);
    mend(&mut line);
    assert_eq!(symbols(&line), "a\u{AC00}|\u{2026}");
}

#[test]
fn names_are_cut_to_the_widest_that_fits_and_fill_the_room() {
    // Two names of 11 and 9 columns, 10 columns besides each, an active tab (no name) of 20.
    let names = ["order_items", "customers", ""];
    let other = [10, 10, 20];
    let whole = 10 + 11 + 10 + 9 + 20;
    assert_eq!(name_caps(&names, &other, whole), Some(vec![11, 11, 11]), "no cut where all fits");
    // One column less: one width for all, the largest that fits.
    assert_eq!(name_caps(&names, &other, whole - 2), Some(vec![9, 9, 9]));
    // A column left over goes to the first name still cut.
    assert_eq!(name_caps(&names, &other, whole - 3), Some(vec![9, 8, 8]));
    // Not below the shortest: the bar scrolls instead.
    assert_eq!(name_caps(&names, &other, 10 + NAME_MIN + 10 + NAME_MIN + 20), Some(vec![NAME_MIN; 3]));
    assert_eq!(name_caps(&names, &other, 10 + NAME_MIN + 10 + NAME_MIN + 20 - 1), None);
}

#[test]
fn a_wide_name_grows_by_whole_characters() {
    // 14 columns of Hangul and underscores: cut to 8 it is 7 wide (a syllable does not fit
    // the eighth column), which stays free; at 9 it is 9 wide.
    let names = ["주문_상세_내역"];
    assert_eq!(name_caps(&names, &[0], 8), Some(vec![8]));
    assert_eq!(name_caps(&names, &[0], 9), Some(vec![9]));
}

/// An app whose tabs are a console and a table tab on `shop.order_items_archive` whose rows are
/// filtered and whose text could not be saved (here: changed on disk), that one active or not.
fn filtered_and_unsaved(icons: datarig_core::config::IconsSetting, active: bool) -> crate::app::App {
    use crate::app::table_query::TableQuery;
    use crate::app::tabs::TableRef;
    use datarig_core::query::{Filter, Query, TableName};
    let mut app = crate::app::App::new(&datarig_core::config::Config::default(), None, datarig_i18n::Lang::En);
    app.icons = icons;
    app.tabs.open(crate::app::TabKind::Console, None, crate::widgets::editor::Editor::new(""));
    let id = app.tabs.open(crate::app::TabKind::Table, None, crate::widgets::editor::Editor::new(""));
    let t = app.tabs.get_mut(id).expect("opened");
    t.doc.table = Some(TableRef { schema: "shop".into(), name: "order_items_archive".into() });
    let name = TableName { database: None, schema: "shop".into(), name: "order_items_archive".into() };
    let q = Query { filter: Some(Filter { text: "id = 7".into(), recognised: None }), ..Query::table(name) };
    // The rows on screen were read with that filter.
    let mut tq = TableQuery::restored(q.clone());
    tq.shown = Some(q);
    t.doc.table_query = Some(Box::new(tq));
    t.doc.conflict = true;
    if !active {
        app.tabs.activate(0);
    }
    app
}

/// The tab bar of `app` drawn `w` columns wide.
fn bar(app: &mut crate::app::App, w: u16) -> String {
    let area = ratatui::layout::Rect::new(0, 0, w, 1);
    let mut buf = ratatui::buffer::Buffer::empty(area);
    super::draw_tab_bar(app, area, &mut buf);
    (0..w).map(|x| buf[(x, 0)].symbol()).collect()
}

#[test]
fn a_tab_both_filtered_and_not_saved_shows_both_marks() {
    use datarig_core::config::IconsSetting;
    let filter = crate::icons::FILTER;
    let unsaved = super::UNSAVED;
    for active in [true, false] {
        // Icons off: `=` for the filter, then `*`; the filter mark is not the unsaved one.
        let line = bar(&mut filtered_and_unsaved(IconsSetting::Off, active), 120);
        assert!(line.contains(&format!("shop.order_items_archive = {unsaved} ")), "active {active}: {line}");
        // Icons on: the filter glyph, then `*`.
        let line = bar(&mut filtered_and_unsaved(IconsSetting::On, active), 120);
        assert!(line.contains(&format!("archive {filter} {unsaved} ")), "active {active}: {line}");
    }
    // Not filtered: `*` alone.
    let mut app = filtered_and_unsaved(IconsSetting::Off, true);
    app.tab_mut().doc.table_query = None;
    let line = bar(&mut app, 120);
    assert!(line.contains(&format!("shop.order_items_archive {unsaved} ")) && !line.contains(" = "), "{line}");
}

#[test]
fn shortening_the_titles_never_cuts_the_filter_or_the_unsaved_mark() {
    use datarig_core::config::IconsSetting;
    let unsaved = super::UNSAVED;
    for icons in [IconsSetting::Off, IconsSetting::On] {
        let mark = crate::icons::filter(icons == IconsSetting::On);
        // The table tab not active, after two consoles: its name is cut, its marks stay.
        let mut app = filtered_and_unsaved(icons, false);
        app.tabs.open(crate::app::TabKind::Console, None, crate::widgets::editor::Editor::new(""));
        let whole = bar(&mut app, 200);
        assert!(whole.contains(&format!("archive {mark} {unsaved} ")), "{icons:?}: {whole}");
        // Its name cut in its middle at one width at least, the bar scrolled at others.
        let mut cut = false;
        for w in [60, 54, 50, 46] {
            let line = bar(&mut app, w);
            assert!(line.contains(&format!(" {mark} {unsaved} ")), "{icons:?} {w}: {line}");
            cut |= !line.contains("order_items_archive");
        }
        assert!(cut, "{icons:?}: the name is cut somewhere");
        // The table tab active and wider than the bar alone: its name gives way, not its marks.
        let mut app = filtered_and_unsaved(icons, true);
        for w in [24, 20, 16] {
            let line = bar(&mut app, w);
            assert!(line.contains(&format!(" {mark} {unsaved} ")), "{icons:?} {w}: {line}");
            assert!(!line.contains("order_items_archive"), "{icons:?} {w}: {line}");
        }
    }
}

/// An app whose active tab is a filtered, unsaved table tab named `name` (a console before it
/// when `before`, after it when `after`).
fn long_active(icons: datarig_core::config::IconsSetting, name: &str, before: bool, after: bool) -> crate::app::App {
    let mut app = filtered_and_unsaved(icons, true);
    app.tab_mut().doc.table.as_mut().expect("a table tab").name = name.into();
    if !before {
        let console = app.tabs.iter().next().expect("a console").id;
        app.tabs.close(console);
    }
    if after {
        app.tabs.open(crate::app::TabKind::Console, None, crate::widgets::editor::Editor::new(""));
    }
    app.tabs.activate(usize::from(before));
    app
}

#[test]
fn an_active_tab_wider_than_the_bar_keeps_its_close_mark_and_marks() {
    use datarig_core::config::IconsSetting;
    let (close, unsaved) = (super::CLOSE, super::UNSAVED);
    let ascii = "n".repeat(100);
    // Fifty Hangul syllables: 100 columns.
    let wide = "\u{AC00}".repeat(50);
    for icons in [IconsSetting::Off, IconsSetting::On] {
        let mark = crate::icons::filter(icons == IconsSetting::On);
        for name in [ascii.as_str(), wide.as_str()] {
            for (before, after) in [(true, true), (true, false), (false, true), (false, false)] {
                let what = format!("{icons:?} {} before {before} after {after}", name.len());
                let mut app = long_active(icons, name, before, after);
                let area = ratatui::layout::Rect::new(0, 0, 80, 1);
                let mut buf = ratatui::buffer::Buffer::empty(area);
                let hits = super::draw_tab_bar(&mut app, area, &mut buf);
                let line: String = (0..80).map(|x| buf[(x, 0)].symbol()).collect();
                assert!(hits.iter().all(|h| h.1 <= 80), "{what}: {hits:?}");
                assert!(line.contains(&format!(" {mark} {unsaved} ")), "{what}: {line}");
                let at = usize::from(before);
                assert!(hits.iter().any(|h| h.2 == TabHit::Close(at)), "{what}: {line}");
                assert!(line.contains(close), "{what}: {line}");
                assert_eq!(line.starts_with('\u{2039}'), before, "{what}: {line}");
                assert_eq!(line.contains('\u{203A}'), after, "{what}: {line}");
            }
        }
    }
}
