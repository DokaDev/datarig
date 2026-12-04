use super::*;
use crate::app::profiles::ProfileForm;
use crate::widgets::text_input::TextInput;

fn commands() -> Overlay {
    Overlay::Commands(CommandLine {
        paths: None,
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

fn question(action: ConfirmAction) -> Overlay {
    Overlay::Confirm(Confirm {
        title: Label::QuitTitle,
        text: Label::QuitTx.into(),
        details: Vec::new(),
        keys: Label::QuitKeys,
        action,
        folder: None,
        path: None,
        tx: None,
        statement: None,
        buttons: Buttons::default(),
    })
}

fn action(o: &Overlays) -> Option<ConfirmAction> {
    o.confirm().map(|c| c.action)
}

/// A dialog that opens by itself never takes the place of an open one, nor opens over it,
/// whatever its kind: it waits, and the dialogs waiting open one at a time, in the order they
/// came, once nothing is open. A dialog the user opens still replaces one of its kind.
#[test]
fn a_dialog_that_opens_by_itself_waits_until_nothing_is_open() {
    let mut o = Overlays::default();
    o.push(question(ConfirmAction::Quit));
    o.push_own(question(ConfirmAction::TrustHostKey), false);
    o.push_own(Overlay::IconsAsk(IconsAsk::default()), false);
    assert_eq!(kinds(&o), [OverlayKind::Confirm], "the higher one waits too");
    assert_eq!(action(&o), Some(ConfirmAction::Quit), "not replaced");
    assert!(!o.release(), "the way is not clear");
    o.close(OverlayKind::Confirm);
    assert!(o.release());
    assert_eq!(action(&o), Some(ConfirmAction::TrustHostKey), "the first that waited");
    assert!(!o.release(), "one at a time");
    o.close(OverlayKind::Confirm);
    assert!(o.release());
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::IconsAsk));
    o.close(OverlayKind::IconsAsk);
    assert!(!o.release() && o.is_empty());
    // While a background event is handled, what opens opens by itself.
    o.push(question(ConfirmAction::Quit));
    let was = o.set_background(true);
    o.push(question(ConfirmAction::Copy));
    o.set_background(was);
    assert_eq!(action(&o), Some(ConfirmAction::Quit));
    o.push(question(ConfirmAction::DeleteFolder));
    assert_eq!((kinds(&o).len(), action(&o)), (1, Some(ConfirmAction::DeleteFolder)), "the user's replaces");
    o.close(OverlayKind::Confirm);
    assert!(o.release());
    assert_eq!(action(&o), Some(ConfirmAction::Copy));
}

/// What finishes building a dialog right after its push reaches that dialog, open or waiting,
/// never another open dialog of its kind; the same question asked again while it waits
/// replaces the one that waits.
#[test]
fn a_dialog_that_waits_is_built_where_it_waits() {
    let mut o = Overlays::default();
    o.push_own(question(ConfirmAction::TrustHostKey), false);
    let was = o.set_background(true);
    o.push(question(ConfirmAction::Copy));
    o.pushed_confirm_mut().unwrap().text = Label::CopyConfirmTitle.into();
    o.push(question(ConfirmAction::Copy));
    o.set_background(was);
    let open = o.confirm().unwrap();
    let asked: Msg = Label::QuitTx.into();
    assert_eq!((open.action, &open.text), (ConfirmAction::TrustHostKey, &asked), "untouched");
    assert!(o.asked(OverlayKind::Confirm) && !o.asked(OverlayKind::RunConfirm));
    o.close(OverlayKind::Confirm);
    assert!(o.release());
    assert_eq!(action(&o), Some(ConfirmAction::Copy));
    o.close(OverlayKind::Confirm);
    assert!(!o.release(), "asked again: one question waited, not two");
    // Opened at once, it is the open one.
    o.push(question(ConfirmAction::Quit));
    o.pushed_confirm_mut().unwrap().text = Label::CopyConfirmTitle.into();
    let built: Msg = Label::CopyConfirmTitle.into();
    assert_eq!(o.confirm().map(|c| &c.text), Some(&built));
}

/// Nor does it open over a question of the status bar; a question of the profile form's test
/// may open over the form, and over nothing else.
#[test]
fn a_dialog_that_opens_by_itself_waits_for_the_status_bar_and_a_test_for_its_form() {
    let mut o = Overlays::default();
    o.set_held(true);
    o.push_own(question(ConfirmAction::TrustHostKey), false);
    assert!(o.is_empty() && !o.release(), "held");
    o.set_held(false);
    assert!(o.release() && o.confirm().is_some());
    o.close(OverlayKind::Confirm);
    o.push(Overlay::ProfileForm(Box::new(ProfileForm::new_profile())));
    assert!(!o.free_for_own(false) && o.free_for_own(true));
    o.push_own(question(ConfirmAction::TrustHostKey), true);
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::Confirm), "over the form");
    o.push(commands());
    o.close(OverlayKind::Confirm);
    o.push_own(question(ConfirmAction::TrustHostKey), true);
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::Commands), "not over the command line");
    o.close(OverlayKind::Commands);
    assert!(o.release());
    assert_eq!(o.top().map(Overlay::kind), Some(OverlayKind::Confirm));
}

/// The dialog on top that opened by itself takes keys once it has been on screen for
/// `ARM_DELAY`: from its first frame, started over by a key that comes before then (so a key
/// held across its coming never answers it), and again when it comes on top once more. One the
/// user opened takes them at once.
#[test]
fn a_dialog_that_opens_by_itself_takes_keys_a_moment_after_it_shows() {
    let t0 = Instant::now();
    let mut o = Overlays::default();
    o.push(question(ConfirmAction::Quit));
    assert!(!o.top_unarmed(t0), "the user's");
    o.close(OverlayKind::Confirm);
    o.push_own(question(ConfirmAction::TrustHostKey), false);
    assert!(o.top_unarmed(t0 + ARM_DELAY * 10), "not drawn yet");
    o.top_drawn(t0);
    o.top_drawn(t0 + ARM_DELAY / 2);
    assert!(o.top_unarmed(t0 + ARM_DELAY / 2));
    assert!(!o.top_unarmed(t0 + ARM_DELAY), "drawn first at t0");
    // A key held across its coming: each repeat starts the moment over.
    let mut t = t0;
    for _ in 0..20 {
        t += ARM_DELAY / 4;
        assert!(o.top_unarmed(t), "held across its coming");
        o.top_too_soon(t);
    }
    assert!(o.top_unarmed(t + ARM_DELAY / 2));
    assert!(!o.top_unarmed(t + ARM_DELAY));
    // Covered by one the user opens, then on top again: its moment starts over.
    o.push(commands());
    assert!(!o.top_unarmed(t + ARM_DELAY), "the command line is the user's");
    o.close(OverlayKind::Commands);
    assert!(o.top_unarmed(t + ARM_DELAY * 5), "on top again, not drawn since");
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
