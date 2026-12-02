use super::*;
use crate::app::profiles::ProfileForm;
use crate::widgets::text_input::TextInput;

fn commands() -> Overlay {
    Overlay::Commands(CommandLine {
        input: TextInput::default(),
        items: Vec::new(),
        selected: 0,
        error: None,
        picked: false,
        list: Default::default(),
        offset: 0,
        press: Default::default(),
        sql: None,
    })
}

fn viewer() -> Overlay {
    Overlay::CellViewer(Viewer { column: "c".into(), text: String::new(), scroll: 0, view_h: 1 })
}

fn kinds(o: &Overlays) -> Vec<OverlayKind> {
    o.iter().map(Overlay::kind).collect()
}

#[test]
fn stack_keeps_rank_order_and_replaces_same_kind() {
    let mut o = Overlays::default();
    assert!(o.is_empty() && !o.modal() && o.top().is_none());
    o.push(viewer());
    assert!(!o.modal(), "the cell viewer does not block the screen");
    o.push(commands());
    o.push(Overlay::ProfileForm(Box::new(ProfileForm::new_profile())));
    assert_eq!(kinds(&o), [OverlayKind::CellViewer, OverlayKind::ProfileForm, OverlayKind::Commands]);
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::Commands), "the command line stays on top");
    assert!(o.modal());
    o.push(commands());
    assert_eq!(kinds(&o).len(), 3, "same kind replaced, not duplicated");
    o.close(OverlayKind::Commands);
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::ProfileForm));
    assert!(o.form_mut().is_some() && o.command_line().is_none() && o.viewer().is_some());
    o.close(OverlayKind::ProfileForm);
    o.close(OverlayKind::CellViewer);
    assert!(o.is_empty());
}

#[test]
fn a_confirmations_buttons_put_the_safe_one_first_and_enter_on_it() {
    let confirm = |action, keys| Confirm {
        title: Label::QuitTitle,
        text: Label::QuitTx.into(),
        details: Vec::new(),
        keys,
        action,
        folder: None,
        path: None,
        tx: None,
        statement: None,
        buttons: Buttons::default(),
    };
    let (b, enter) = confirm(ConfirmAction::Quit, Label::QuitKeys).buttons();
    assert_eq!(b, [(Label::DialogButtonStay, KeyCode::Char('n')), (Label::DialogButtonQuit, KeyCode::Char('y'))]);
    assert_eq!(enter, Some(0), "Enter stays");
    let (b, enter) = confirm(ConfirmAction::TrustHostKey, Label::SshHostKeyKeys).buttons();
    assert_eq!((b[1].0, enter), (Label::DialogButtonTrust, Some(0)));
    let (b, enter) = confirm(ConfirmAction::Copy, Label::CopyConfirmKeys).buttons();
    assert_eq!((b[1].0, enter), (Label::DialogButtonCopy, Some(1)), "Enter copies: nothing is lost");
    let conflict = ConfirmAction::ScriptConflict(crate::app::TabId(1));
    let (b, enter) = confirm(conflict, Label::ScriptsConflictKeys).buttons();
    let keys: Vec<KeyCode> = b.iter().map(|b| b.1).collect();
    assert_eq!((keys, enter), (vec![KeyCode::Esc, KeyCode::Char('r'), KeyCode::Char('o')], None));
    let (b, _) = confirm(conflict, Label::ScriptsConflictMissingKeys).buttons();
    assert_eq!(b, [(Label::DialogButtonLater, KeyCode::Esc), (Label::DialogButtonSaveAgain, KeyCode::Char('o'))]);
    // A clear says so on its button, as its question and keys do; Enter cancels.
    let (b, enter) = confirm(ConfirmAction::FilterHistoryClear { all: false }, Label::TableHistoryClearKeys).buttons();
    assert_eq!(b, [(Label::DialogButtonCancel, KeyCode::Char('n')), (Label::DialogButtonClear, KeyCode::Char('y'))]);
    assert_eq!(enter, Some(0), "Enter cancels");
}

#[test]
fn buttons_say_which_one_is_under_the_pointer_and_whether_that_changed() {
    let mut b = Buttons { rects: vec![Rect::new(10, 5, 6, 1), Rect::new(19, 5, 8, 1)], ..Default::default() };
    assert_eq!(b.at(10, 5), Some(0));
    assert_eq!(b.at(16, 5), None, "between them");
    assert_eq!(b.at(26, 5), Some(1));
    assert!(!b.hover(0, 0));
    assert!(b.hover(20, 5));
    assert!(!b.hover(21, 5), "the same button");
    assert!(b.hover(12, 5));
    assert!(b.hover(12, 6), "off them");
    assert_eq!(b.hover, None);
}

#[test]
fn a_button_acts_on_the_release_over_the_one_pressed_once_armed() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let (down, up) = (MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left));
    let t0 = Instant::now();
    let mut b = Buttons { rects: vec![Rect::new(10, 5, 6, 1), Rect::new(19, 5, 8, 1)], ..Default::default() };
    // Not drawn yet: nothing is armed.
    assert_eq!(b.press(down, 20, 5, t0), None);
    assert_eq!(b.press(up, 20, 5, t0), None);
    b.press.drawn(true, t0);
    let late = t0 + ARM_DELAY;
    assert_eq!(b.press(down, 20, 5, t0 + ARM_DELAY / 2), None);
    assert_eq!(b.press(up, 20, 5, late), None, "pressed within the delay");
    assert_eq!(b.press(down, 20, 5, late), None, "a press only arms");
    assert_eq!(b.press(up, 20, 5, late), Some(1));
    assert_eq!(b.press(down, 20, 5, late), None);
    assert_eq!(b.press(up, 11, 5, late), None, "released over the other button");
    assert_eq!(b.press(up, 20, 5, late), None, "a release disarms");
}

#[test]
fn a_press_counts_from_when_the_dialog_came_on_top() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let (down, up) = (MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left));
    let t0 = Instant::now();
    let mut p: Press<usize> = Press::default();
    p.drawn(false, t0);
    assert_eq!(p.shown_at, None, "covered: no clock");
    let later = t0 + ARM_DELAY * 3;
    p.drawn(true, later);
    assert_eq!(p.press(down, Some(1), later), None);
    assert_eq!(p.press(up, Some(1), later), None, "on top only now");
    p.drawn(true, later + ARM_DELAY);
    assert_eq!(p.shown_at, Some(later), "redraws keep the clock");
    p.press(down, Some(1), later + ARM_DELAY);
    p.drawn(false, later + ARM_DELAY);
    assert_eq!((p.shown_at, p.armed), (None, None), "covered again: the clock and the arm go");
    p.drawn(true, later + ARM_DELAY * 2);
    p.press(down, Some(1), later + ARM_DELAY * 3);
    p.disarm();
    assert_eq!(p.press(up, Some(1), later + ARM_DELAY * 3), None, "disarmed");
}

#[test]
fn a_body_scrolls_within_what_it_holds() {
    let mut b = Body { max_scroll: 10, page: 4, ..Body::default() };
    for (code, to) in [
        (KeyCode::Char('j'), 1),
        (KeyCode::Down, 2),
        (KeyCode::PageDown, 6),
        (KeyCode::PageDown, 10),
        (KeyCode::Char('j'), 10),
        (KeyCode::Char('k'), 9),
        (KeyCode::Up, 8),
        (KeyCode::PageUp, 4),
        (KeyCode::PageUp, 0),
        (KeyCode::Up, 0),
        (KeyCode::End, 10),
        (KeyCode::Home, 0),
    ] {
        assert!(b.scroll_key(code), "{code:?}");
        assert_eq!(b.scroll, to, "{code:?}");
    }
    for code in [KeyCode::Char('y'), KeyCode::Enter, KeyCode::Tab, KeyCode::Left, KeyCode::Char('l')] {
        assert!(!b.scroll_key(code), "{code:?}");
    }
    // Laid out again only for another width.
    let sql = ["SELECT 1,\n  2", "DELETE FROM t"];
    assert_eq!(b.lay_out(sql.into_iter(), 40).iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(b.lay_out(std::iter::empty(), 40).len(), 2, "the same width: kept");
    let narrow = b.lay_out(sql.into_iter(), 4);
    assert!(narrow.iter().all(|r| r.len() > 2), "another width: again, {narrow:?}");
    assert!(narrow.iter().flatten().all(|(i, t)| i + crate::text::width(t) <= 4), "{narrow:?}");
}
