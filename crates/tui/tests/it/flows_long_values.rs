//! A result whose values are long (about 1 MB each): as quick to draw as one with short values, as only what fits on
//! the screen is read of a value, and the same to look at.

use crate::common;

use common::*;
use datarig_core::driver::{CellKind, CellRule, ColumnMeta, DbEvent, StorageClass, StorageClasses};
use datarig_i18n::Lang;
use datarig_tui::app::{DetailTab, Focus};
use ratatui::crossterm::event::KeyCode;
use std::time::{Duration, Instant};

/// A page of 100 rows, each with a value of `size` bytes made of `unit`, in the grid, the cursor on the value of the
/// second row; and how long it took to take the page in.
fn page(unit: &str, size: usize, by_class: bool, detail: Option<DetailTab>) -> (Harness, Duration) {
    let mut h = Harness::connected(Lang::En);
    h.app.run(vec!["SELECT 1".into()]);
    let id = h.app.tab().exec.query_id;
    let mut column = meta("body", "text", false, false);
    if by_class {
        column = ColumnMeta { cells: CellRule::ByClass { text: CellKind::Plain, flag: false }, ..column };
        // Text that reads as a number is said to be text.
        let text = (0..100).filter(|_| unit == "7").map(|n| (n, 1, StorageClass::Text)).collect();
        h.db(DbEvent::Classes { id, classes: StorageClasses(text) });
    }
    let value = match unit {
        "41" => format!("0x{}", unit.repeat(size / 2)),
        unit => unit.repeat(size / unit.len()),
    };
    let rows = (0..100).map(|n| vec![Some(n.to_string()), Some(value.clone())]).collect();
    let columns = Some(vec![meta("id", "int8", true, false), column]);
    let t = Instant::now();
    h.db(DbEvent::Page { id, columns, rows, more: false, elapsed: Duration::ZERO });
    let taken = t.elapsed();
    h.app.focus = Focus::Results;
    h.app.detail.visible = detail.is_some();
    h.app.detail.tab = detail.unwrap_or(DetailTab::Cell);
    h.draw(160, 45);
    h.key(KeyCode::Char('l'));
    h.key(KeyCode::Char('j'));
    (h, taken)
}

/// The quickest of five draws, the cursor moved by a row before each.
fn draws(h: &mut Harness) -> Duration {
    let one = |_| {
        h.key(KeyCode::Char('j'));
        let t = Instant::now();
        h.draw(160, 45);
        t.elapsed()
    };
    (0..5).map(one).min().unwrap()
}

/// Values a thousand times as long are not drawn a thousand times as slowly: where a draw reads all of them, it takes
/// hundreds of times as long as with the short ones.
#[test]
fn long_values_are_drawn_as_quickly_as_short_ones() {
    for (unit, by_class) in [("x", false), ("가", false), ("ab\n", false), ("x", true), ("7", true), ("41", true)] {
        for detail in [None, Some(DetailTab::Row), Some(DetailTab::Cell)] {
            let what = format!("{unit:?}, by class: {by_class}, {detail:?}");
            let (mut short, short_page) = page(unit, 1_200, by_class, detail);
            let (mut long, long_page) = page(unit, 1_200_000, by_class, detail);
            let (s, l) = (draws(&mut short), draws(&mut long));
            // Room for a busy machine: reading it all took seconds.
            let room = Duration::from_millis(200);
            assert!(l < s * 10 + room, "{what}: {l:?} to draw, {s:?} with short values");
            assert!(
                long_page < short_page * 10 + room,
                "{what}: {long_page:?} to take in, {short_page:?} with short values"
            );
        }
    }
}

#[test]
fn long_values_look_as_short_ones() {
    for (unit, by_class) in [("x", false), ("가e\u{301}", false), ("ab\r\n\t", false), ("7", true), ("41", true)] {
        for detail in [None, Some(DetailTab::Row)] {
            let (mut short, _) = page(unit, 1_200, by_class, detail);
            let (mut long, _) = page(unit, 1_200_000, by_class, detail);
            let (s, l) = (short.draw(160, 45), long.draw(160, 45));
            assert_eq!(s.backend().buffer(), l.backend().buffer(), "{unit:?}, by class: {by_class}, {detail:?}");
        }
    }
}
