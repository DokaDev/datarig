//! The Relations view's shimmer while `[ui] animations` is on: a band of light sweeps across the
//! names of the lit cards and the lit rows, then rests; on 24-bit colours a soft wave flows along
//! the lit lines in the place of the dash. The glyphs never change, and nothing else moves.

use crate::flows_relations_draw::{card_at, cells_of, dash, dashing, flowing, glyphs, hover, still};

use datarig_core::config::Animations;
use datarig_tui::app::animation::IDLE;
use datarig_tui::app::relations::flow;
use datarig_tui::app::relations::shimmer::{self, CYCLE, Glow, SWEEP, band, phase, wave};
use datarig_tui::theme::{self, ColorDepth, Theme};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::MouseEventKind;
use ratatui::style::{Color, Modifier};
use std::sync::Arc;
use std::time::Duration;

/// Each cell of `text` as drawn: its colour and whether it is bold.
fn drawn_as(term: &Terminal<TestBackend>, text: &str) -> Vec<(Color, bool)> {
    cells_of(term, text).iter().map(|c| (c.fg, c.modifier.contains(Modifier::BOLD))).collect()
}

/// A lit name `w` cells wide drawn in `base` (bold or not) at sweep frame `frame`, as `glow`
/// brightens it.
fn swept(glow: Glow, base: Color, bold: bool, w: usize, frame: u64) -> Vec<(Color, bool)> {
    let cell = |k: usize| {
        let level = phase(frame).map_or(0.0, |t| band(k, w, t));
        match glow.name(base, level) {
            Some(st) => (st.fg.unwrap_or(base), bold || st.add_modifier.contains(Modifier::BOLD)),
            None => (base, bold),
        }
    };
    (0..w).map(cell).collect()
}

/// The dark theme the suite draws with, on 24-bit colours.
fn truecolor() -> Glow {
    Glow::of(&theme::DARK, ColorDepth::TrueColor)
}

/// With the start focused every card and the key rows are lit: a band crosses the title
/// `users` (bold in the text colour) and the row `user_id` (the lit colour) from their first
/// cell to their last in the same 20 frames, then the names rest for 28.
#[test]
fn a_band_sweeps_across_the_lit_names_then_rests() {
    let mut h = flowing();
    let (fg, lit) = (theme::DARK.fg, theme::DARK.relations);
    let (mut title_lit, mut row_lit) = (false, false);
    for f in 0..CYCLE + 2 {
        let term = h.draw(120, 40);
        let (title, row) = (drawn_as(&term, "users"), drawn_as(&term, "user_id"));
        assert_eq!(title, swept(truecolor(), fg, true, 5, f), "the title at frame {f}");
        assert_eq!(row, swept(truecolor(), lit, false, 7, f), "the row at frame {f}");
        let rests = f % CYCLE == 0 || f % CYCLE >= SWEEP;
        if rests {
            assert_eq!(title, vec![(fg, true); 5], "frame {f}: static");
            assert_eq!(row, vec![(lit, false); 7], "frame {f}: static");
        }
        title_lit |= title.iter().any(|c| c.0 != fg);
        row_lit |= row.iter().any(|c| c.0 != lit);
        h.advance(shimmer::STEP);
    }
    assert!(title_lit && row_lit, "the band crossed both");
    // At its peak a row's cell takes the peak colour, bold.
    let peak = truecolor().name(lit, 1.0).unwrap().fg.unwrap();
    let mut h = flowing();
    h.draw(120, 40);
    // `user_id`, 7 cells: frame 10 puts the centre near cell 3.
    h.advance(shimmer::STEP * 10);
    let row = drawn_as(&h.draw(120, 40), "user_id");
    let brightest = row
        .iter()
        .max_by(|a, b| {
            theme::contrast_ratio(a.0, theme::DARK.bg).total_cmp(&theme::contrast_ratio(b.0, theme::DARK.bg))
        })
        .unwrap();
    assert!(brightest.1, "the band's core is bold");
    assert!(theme::contrast_ratio(brightest.0, theme::DARK.bg) > theme::contrast_ratio(lit, theme::DARK.bg));
    assert!(theme::contrast_ratio(brightest.0, theme::DARK.bg) <= theme::contrast_ratio(peak, theme::DARK.bg) + 1e-9);
}

/// The names of cards and rows the focus does not light never change.
#[test]
fn unlit_names_never_change() {
    let mut h = flowing();
    h.draw(120, 40);
    h.keys("h");
    let fg = theme::DARK.fg;
    let mut users = false;
    for f in 0..SWEEP {
        let term = h.draw(120, 40);
        assert_eq!(drawn_as(&term, "addresses"), vec![(fg, true); 9], "frame {f}");
        assert_eq!(drawn_as(&term, "shipping_address_id"), vec![(fg, false); 19], "frame {f}");
        users |= drawn_as(&term, "users").iter().any(|c| c.0 != fg);
        h.advance(shimmer::STEP);
    }
    assert!(users, "the focused card's title is swept");
}

/// On 24-bit colours a soft wave flows along every lit line the way the key points: each cell's
/// colour is the lit colour mixed towards its peak by its level, eight cells from crest to crest,
/// 0.75 cell a frame of the lines' clock. The glyphs, the counts, the joints and the unlit lines
/// stay as they are.
#[test]
fn a_soft_wave_flows_along_the_lit_lines() {
    let mut h = flowing();
    let lit = theme::DARK.relations;
    let expect = |ds: &[usize], out: bool, f: u64| -> Vec<Color> {
        ds.iter().map(|&d| truecolor().line(lit, wave(d, out, f))).collect()
    };
    let colours = |term: &Terminal<TestBackend>, text: &str| -> Vec<Color> {
        cells_of(term, text).iter().map(|c| c.fg).collect()
    };
    // `users`, out from the start: `─────┐` the cells 9 to 4 from the start; `payments`, in
    // to it: `├────` 11 to 15.
    let first = h.draw(120, 40);
    let mut last = colours(&first, "─────┐");
    for f in 0..5 {
        let term = h.draw(120, 40);
        assert_eq!(colours(&term, "─────┐"), expect(&[9, 8, 7, 6, 5, 4], true, f), "frame {f}");
        assert_eq!(colours(&term, "├────")[1..], expect(&[12, 13, 14, 15], false, f), "frame {f}");
        assert_eq!(glyphs(&term), glyphs(&first), "the glyphs stay");
        let count = cells_of(&term, "├─1─────┐");
        assert_eq!((count[0].fg, count[2].fg), (lit, lit), "a joint and a count stay lit");
        if f > 0 {
            assert_ne!(colours(&term, "─────┐"), last, "frame {f} moved");
        }
        last = colours(&term, "─────┐");
        h.advance(flow::STEP);
    }
    // Another focus: the lines it does not light stay unlit, whole.
    h.keys("h");
    for f in 0..3 {
        let term = h.draw(120, 40);
        assert_eq!(dash(&term, "├────"), ".....", "frame {f}");
        assert_eq!(dash(&term, "┌───"), "....", "frame {f}");
        assert_eq!(colours(&term, "─────┐"), expect(&[9, 8, 7, 6, 5, 4], true, f), "started over: frame {f}");
        h.advance(flow::STEP);
    }
}

/// On 256 colours the lines keep the dash, and the band is a palette colour one step brighter.
#[test]
fn on_256_colours_the_lines_dash_and_the_band_steps() {
    let mut h = dashing();
    let glow = Glow::of(&theme::DARK.for_256(), ColorDepth::Indexed256);
    let lit = theme::DARK.relations;
    let term = h.draw(120, 40);
    assert_eq!(dash(&term, "─────┐"), "##.###");
    assert_eq!(dash(&term, "├────"), ".###.");
    let mut stepped = false;
    for f in 0..SWEEP {
        let term = h.draw(120, 40);
        let row = drawn_as(&term, "user_id");
        assert_eq!(row, swept(glow, lit, false, 7, f), "frame {f}");
        assert!(row.iter().all(|c| c.0 == lit || matches!(c.0, Color::Indexed(_))), "frame {f}");
        stepped |= row.iter().any(|c| matches!(c.0, Color::Indexed(_)));
        if f == 2 {
            assert_eq!(dash(&term, "─────┐"), "#.###.", "the dash's next frame");
        }
        h.advance(shimmer::STEP);
    }
    assert!(stepped, "the band crossed the row");
}

/// The timer: a frame every 62.5 ms while a band sweeps, only the lines' clock (125 ms) while
/// the names rest, up to the next sweep's start; on 256 colours alike.
#[test]
fn the_sweep_wakes_twice_as_often_as_the_lines() {
    for depth in [ColorDepth::TrueColor, ColorDepth::Indexed256] {
        let mut h = flowing();
        h.app.theme_name = "dark".into();
        h.app.set_color_depth(depth);
        h.draw(120, 40);
        let t0 = h.clock.now();
        let ms = |n: u64| t0 + Duration::from_micros(n * 1000);
        assert_eq!(h.app.animation_due(t0), Some(t0 + shimmer::STEP), "{depth:?}");
        assert!(h.app.needs_tick());
        assert_eq!(h.app.next_tick(t0), Some(t0 + shimmer::STEP), "{depth:?}: the sweep's next frame");
        assert_eq!(h.app.next_tick(ms(10)), Some(t0 + shimmer::STEP));
        assert_eq!(h.app.next_tick(ms(70)), Some(ms(125)));
        assert_eq!(h.app.next_tick(ms(1180)), Some(ms(1187) + Duration::from_micros(500)), "the last sweep frame");
        // At rest (frame 32): the lines' next frame, not the sweep's.
        assert_eq!(h.app.next_tick(ms(2010)), Some(ms(2125)), "{depth:?}: the lines' clock");
        assert_eq!(h.app.next_tick(ms(2990)), Some(ms(3000)), "{depth:?}: the next sweep");
        assert_eq!(h.app.next_tick(ms(3010)), Some(ms(3062) + Duration::from_micros(500)), "{depth:?}: sweeping again");
    }
    // Nothing moving, nothing wakes (the cases of the lines' own test hold for the names).
    let mut off = flowing();
    off.app.prefs.animations = Animations::Off;
    off.draw(120, 40);
    still(&off, "the setting off");
}

/// A minute without input: the lines hold their frame, and a sweep under way then crosses to its
/// end and the names rest; the last deadline is that end, then nothing wakes.
#[test]
fn an_idle_sweep_finishes_then_the_names_rest() {
    let mut h = flowing();
    h.draw(120, 40);
    let (fg, lit) = (theme::DARK.fg, theme::DARK.relations);
    // Input five sweep frames in: the minute runs out at sweep frame 965, 5 into a sweep that
    // ends at 980.
    h.advance(shimmer::STEP * 5);
    h.mouse(MouseEventKind::Moved, 1, 1);
    h.draw(120, 40);
    let stop = h.clock.now() + IDLE;
    h.advance(IDLE + shimmer::STEP * 3);
    let term = h.draw(120, 40);
    let row = drawn_as(&term, "user_id");
    assert_eq!(row, swept(truecolor(), lit, false, 7, 968), "the sweep goes on");
    assert!(row.iter().any(|c| c.0 != lit), "the band on the row");
    let lines = cells_of(&term, "─────┐").iter().map(|c| c.fg).collect::<Vec<_>>();
    assert_eq!(h.app.animation_due(h.clock.now()), Some(stop + shimmer::STEP * 4), "the sweep's next frame");
    assert!(h.app.needs_tick());
    for _ in 0..11 {
        h.advance(shimmer::STEP);
        h.draw(120, 40);
        assert!(h.app.animation_due(h.clock.now()).is_some(), "still sweeping");
    }
    h.advance(shimmer::STEP);
    assert_eq!(h.clock.now(), stop + shimmer::STEP * 15, "the sweep's end");
    let term = h.draw(120, 40);
    assert_eq!(drawn_as(&term, "user_id"), vec![(lit, false); 7], "the names rest");
    assert_eq!(drawn_as(&term, "users"), vec![(fg, true); 5]);
    let held = cells_of(&term, "─────┐").iter().map(|c| c.fg).collect::<Vec<_>>();
    assert_eq!(held, lines, "the lines held their frame");
    still(&h, "the sweep ended a minute after the last input");
    h.advance(Duration::from_secs(5));
    let term = h.draw(120, 40);
    assert_eq!(drawn_as(&term, "user_id"), vec![(lit, false); 7], "still at rest");
    still(&h, "later");
}

/// The pointer onto another card lights its relations and starts the sweep over, from its first
/// frame (the band not yet on the names).
#[test]
fn a_hover_change_starts_the_sweep_over() {
    let mut h = flowing();
    h.draw(120, 40);
    h.advance(shimmer::STEP * 9);
    let lit = theme::DARK.relations;
    assert!(drawn_as(&h.draw(120, 40), "user_id").iter().any(|c| c.0 != lit), "the band on the row");
    let users = card_at(&h, "users");
    h.advance(shimmer::STEP);
    assert!(hover(&mut h, users));
    let term = h.draw(120, 40);
    let now = h.clock.now();
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().flow.as_ref().unwrap().motion.since, now);
    assert_eq!(drawn_as(&term, "user_id"), vec![(lit, false); 7], "frame 0: no band yet");
    assert_eq!(h.app.next_tick(now), Some(now + shimmer::STEP));
    // The same card again: nothing starts over.
    h.advance(shimmer::STEP * 4);
    assert!(!hover(&mut h, (users.0 + 1, users.1)));
    h.draw(120, 40);
    assert_eq!(h.app.tab().doc.relations.as_ref().unwrap().flow.as_ref().unwrap().motion.since, now);
}

/// A theme with a Relations colour of its own lights the whole view in it: every cell of the
/// view the warm accent lit before, and no other cell of the screen. The sweep and the lines'
/// motion are blended from it too: a blend on 24-bit colours, a palette step on 256, the bright
/// variant of a named colour.
#[test]
fn everything_lit_follows_the_themes_relations_colour() {
    let pink = Color::Rgb(0xFF, 0x69, 0xB4);
    let looks = [
        (theme::DARK, pink, ColorDepth::TrueColor),
        (theme::DARK.for_256(), pink, ColorDepth::Indexed256),
        (theme::TERMINAL, Color::Green, ColorDepth::TrueColor),
    ];
    for (base, own, depth) in looks {
        let th = Theme { relations: own, ..base.clone() };
        let screen = |th: &Theme, animations: Animations, frame: u32| {
            let mut h = flowing();
            h.app.prefs.animations = animations;
            h.app.color_depth = depth;
            h.app.theme = Arc::new(th.clone());
            h.draw(120, 40);
            h.advance(shimmer::STEP * frame);
            let term = h.draw(120, 40);
            (term, h.app.layout.results)
        };
        // Still: the same screen, the lit cells of the view in the new colour.
        let (before, view) = screen(&base, Animations::Off, 0);
        let (after, _) = screen(&th, Animations::Off, 0);
        let (before, after) = (before.backend().buffer(), after.backend().buffer());
        let mut lit = 0;
        for at in view.positions() {
            let (old, new) = (&before[at], &after[at]);
            let mut want = old.clone();
            if old.fg == base.accent_warm {
                want.fg = own;
                lit += 1;
            }
            assert_eq!(*new, want, "{depth:?} {own:?} at {at:?}");
        }
        assert!(lit > 100, "{depth:?} {own:?}: {lit} lit cells");
        for at in before.area.positions().filter(|at| !view.contains(*at)) {
            assert_eq!(after[at], before[at], "{depth:?} {own:?}: outside the view at {at:?}");
        }
        // Moving, the band in the middle of `user_id`.
        let glow = Glow::of(&th, depth);
        let (term, _) = screen(&th, Animations::On, 10);
        let row = drawn_as(&term, "user_id");
        assert_eq!(row, swept(glow, own, false, 7, 10), "{depth:?} {own:?}");
        assert!(row.iter().any(|c| c.0 != own && c.1), "{depth:?} {own:?}: the band on the row");
        // `─────┐`, 9 to 4 cells out from the start, at the lines' frame 5.
        let line: Vec<Color> = cells_of(&term, "─────┐").iter().map(|c| c.fg).collect();
        let want: Vec<Color> = [9, 8, 7, 6, 5, 4]
            .into_iter()
            .map(|d| match glow.smooth() {
                true => glow.line(own, wave(d, true, 5)),
                false if flow::in_dash(d, true, 5) => own,
                false => th.fg_muted,
            })
            .collect();
        assert_eq!(line, want, "{depth:?} {own:?}");
    }
}
