//! A status bar message longer than its room: cut, it says where it is whole (`:message`), and
//! `:message` shows it whole, wrapped, also once it faded.

use crate::common;

use common::*;
use crossterm::event::KeyCode;
use datarig_i18n::{Label, Lang};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::{Level, Notice};

const WHOLE: &str = "Not copied: only the start of the statement was read, and run alone it could do more than the \
                     whole statement (o opens it in a console, not run)";

/// The status bar's line of a screen `w` wide.
fn bar(h: &mut Harness, w: u16, ht: u16) -> String {
    h.screen(w, ht).lines().nth(ht as usize - 1).unwrap_or_default().to_string()
}

#[test]
fn a_cut_message_says_where_it_is_whole_and_message_shows_it() {
    let mut h = Harness::connected(Lang::En);
    h.app.transient = Some((Notice::new(Label::MonitorCopyCut, Level::Warning), std::time::Instant::now()));
    let line = bar(&mut h, 80, 24);
    // Its start kept, then the mark, whole, right before the language.
    assert!(line.contains("│ Not copied: only the start of") && line.contains(" · :msg EN"), "{line}");
    assert!(!line.contains("whole statement (o opens"), "cut at 80 columns: {line}");
    insta::assert_snapshot!("status_message_cut_en_80x24", h.draw(80, 24).backend());
    // Wide enough: whole, without the mark.
    let line = bar(&mut h, 200, 40);
    assert!(line.contains(WHOLE) && !line.contains(":msg"), "{line}");
    insta::assert_snapshot!("status_message_cut_en_160x40", h.draw(160, 40).backend());
    // Faded, the bar back to its steady line: `:msg` still shows it whole, wrapped.
    h.app.transient = None;
    let line = bar(&mut h, 80, 24);
    assert!(!line.contains("Not copied"), "{line}");
    h.command("msg");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::SessionView));
    let screen = h.screen(80, 24);
    let flat: String = screen.replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("(o opens it in a console, not run)"), "{screen}");
    insta::assert_snapshot!("status_message_whole_en_80x24", h.draw(80, 24).backend());
    insta::assert_snapshot!("status_message_whole_en_160x40", h.draw(160, 40).backend());
    h.key(KeyCode::Esc);
    assert_eq!(h.overlay_kind(), None);
    h.command("message");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::SessionView), "its long name too");
}

/// Before any message, `:message` says there is none.
#[test]
fn message_without_one_says_so() {
    let mut h = Harness::connected(Lang::En);
    h.app.last_status = None;
    h.command("msg");
    assert_eq!(h.overlay_kind(), None);
    let line = bar(&mut h, 120, 40);
    assert!(line.contains("No message yet"), "{line}");
}

/// With little room left (an open transaction's line, a long connection name), a cut notice
/// still ends with the whole mark at 80x24.
#[test]
fn the_mark_is_never_cut_at_80x24() {
    use datarig_core::driver::DbEvent;
    let mut h = Harness::connected(Lang::En);
    h.db(DbEvent::Block(true));
    h.db(DbEvent::TxOpen(true));
    h.app.transient = Some((Notice::new(Label::MonitorCopyCut, Level::Warning), std::time::Instant::now()));
    let line = bar(&mut h, 80, 24);
    assert!(line.contains("TX open") && line.contains("│ Not") && line.contains(" · :msg EN"), "{line}");
}
