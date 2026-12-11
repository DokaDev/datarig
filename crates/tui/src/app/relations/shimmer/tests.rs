use super::*;
use crate::theme::{BUILTINS, TERMINAL, contrast_ratio, nearest, rgb_of};
use ratatui::style::Modifier;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

fn rgb(i: u8) -> Color {
    let (r, g, b) = rgb_of(i);
    Color::Rgb(r, g, b)
}

/// On 24-bit colours every built-in with RGB colours blends, and its peaks (the names' and the
/// lines') stand further from the background than the lit colour itself.
#[test]
fn a_truecolor_peak_never_reads_less_well_than_the_lit_colour() {
    for (name, th) in BUILTINS.iter().copied() {
        let (lit, bg) = (th.relations_lit(), th.bg);
        let glow = Glow::of(th, ColorDepth::TrueColor);
        if !matches!((lit, bg), (Color::Rgb(..), Color::Rgb(..))) {
            assert!(!glow.smooth(), "{name}: no RGB, no blend");
            continue;
        }
        assert!(glow.smooth(), "{name}");
        let base = contrast_ratio(lit, bg);
        let peak = glow.name(lit, 1.0).and_then(|s| s.fg).expect("a colour at the peak");
        assert!(contrast_ratio(peak, bg) > base, "{name}: name peak {peak:?}");
        let line = glow.line(lit, 1.0);
        assert!(contrast_ratio(line, bg) > contrast_ratio(peak, bg), "{name}: the lines' peak is stronger");
        assert_eq!(glow.line(lit, 0.0), lit, "{name}: a trough is the lit colour");
        assert_eq!(glow.name(lit, 0.0), None, "{name}: off the band nothing changes");
        let mid = glow.name(lit, 0.5).and_then(|s| s.fg).unwrap();
        assert!(mid != lit && mid != peak, "{name}: half way between");
    }
}

/// On 256 colours the band is the lit colour's palette entry one step further from the
/// background, and reads better than it.
#[test]
fn on_256_colours_the_band_is_one_palette_step() {
    for &(name, th) in BUILTINS {
        let th = th.for_256();
        let (Color::Rgb(r, g, b), Color::Rgb(..)) = (th.relations_lit(), th.bg) else { continue };
        let glow = Glow::of(&th, ColorDepth::Indexed256);
        assert!(!glow.smooth(), "{name}: the lines keep the dash");
        let lit = nearest((r, g, b));
        let Some(Color::Indexed(band)) = glow.name(th.relations_lit(), 1.0).and_then(|s| s.fg) else {
            panic!("{name}: a palette colour")
        };
        assert_ne!(band, lit, "{name}");
        assert!(contrast_ratio(rgb(band), th.bg) > contrast_ratio(rgb(lit), th.bg), "{name}: {lit} -> {band}");
        assert_eq!(glow.name(th.relations_lit(), 0.4), None, "{name}: two states only");
        assert!(glow.name(th.relations_lit(), 0.5).is_some(), "{name}");
    }
    // A dark background: every channel up a level; a light one: the strongest down a level.
    let step = |th: &Theme| match Glow::of(&th.for_256(), ColorDepth::Indexed256).name(th.relations_lit(), 1.0) {
        Some(Style { fg: Some(Color::Indexed(i)), .. }) => i,
        other => panic!("{other:?}"),
    };
    assert_eq!(step(&crate::theme::TOKYO_NIGHT_NIGHT), 222);
    assert_eq!(step(&crate::theme::HIGH_CONTRAST), 221);
    assert_eq!(step(&crate::theme::LIGHT), 94);
    assert_eq!(step(&crate::theme::CATPPUCCIN_LATTE), 130);
}

/// Named colours take their bright variant and bold; a colour with none bold only.
#[test]
fn named_colours_take_the_bright_variant_and_bold() {
    let glow = Glow::of(&TERMINAL, ColorDepth::TrueColor);
    assert!(!glow.smooth(), "the terminal's colours: the lines keep the dash");
    let bold = Style::new().add_modifier(Modifier::BOLD);
    assert_eq!(glow.name(TERMINAL.relations_lit(), 1.0), Some(bold.fg(Color::LightMagenta)));
    assert_eq!(glow.name(Color::Yellow, 0.5), Some(bold.fg(Color::LightYellow)));
    assert_eq!(glow.name(Color::Reset, 1.0), Some(bold));
    assert_eq!(glow.name(Color::White, 1.0), Some(bold));
    assert_eq!(glow.name(Color::LightMagenta, 1.0), Some(bold));
    assert_eq!(glow.name(Color::Magenta, 0.2), None);
    // A palette colour of a user theme: the cube step; outside the cube bold only.
    assert_eq!(glow.name(Color::Indexed(215), 1.0), Some(bold.fg(Color::Indexed(222))));
    assert_eq!(glow.name(Color::Indexed(3), 1.0), Some(bold));
}

/// The band's core is bold too.
#[test]
fn the_band_core_is_bold() {
    let glow = Glow::of(&crate::theme::DARK, ColorDepth::TrueColor);
    let lit = crate::theme::DARK.relations_lit();
    let bold = |l: f32| glow.name(lit, l).unwrap().add_modifier.contains(Modifier::BOLD);
    assert!(bold(0.9) && bold(0.61));
    assert!(!bold(0.6) && !bold(0.3));
}

/// A cosine bump three cells each side of its centre, the same share of the way across every
/// text: before the text at the start, past it at the end.
#[test]
fn the_band_sweeps_each_text_together() {
    for w in [1, 4, 7, 30] {
        assert!((0..w).all(|k| band(k, w, 0.0) == 0.0), "{w}: before the text");
        assert!((0..w).all(|k| band(k, w, 1.0) == 0.0), "{w}: past it");
    }
    // `w` 7 half way: the centre on cell 3.
    assert!(near(band(3, 7, 0.5), 1.0));
    assert!(near(band(2, 7, 0.5), band(4, 7, 0.5)), "symmetric");
    assert!(near(band(2, 7, 0.5), 0.75), "a cell from the centre");
    assert!(near(band(0, 7, 0.5), 0.0), "three cells off");
    assert!(band(1, 7, 0.5) < band(2, 7, 0.5));
    // A 30-cell name and a 4-cell one: the band at the same share of each.
    let peak = |w: usize, t: f32| (0..w).max_by(|a, b| band(*a, w, t).total_cmp(&band(*b, w, t))).unwrap();
    assert!(near(band(14, 30, 0.5), band(15, 30, 0.5)), "the centre between cells 14 and 15");
    assert!([14, 15].contains(&peak(30, 0.5)));
    assert!(peak(4, 0.5) == 1 || peak(4, 0.5) == 2);
}

/// Crests eight cells apart, a plain raised cosine, moving 0.75 cell a frame the way the key
/// points.
#[test]
fn the_wave_flows_the_way_the_key_points() {
    for out in [true, false] {
        for d in 0..16 {
            assert!(near(wave(d, out, 3), wave(d + 8, out, 3)), "period 8");
        }
        assert!(near(wave(0, out, 0), 1.0), "a crest");
        assert!(near(wave(4, out, 0), 0.0), "a trough");
        assert!(near(wave(2, out, 0), 0.5) && near(wave(6, out, 0), 0.5), "half two cells off a crest");
        // Two lines of a trunk, at the same distance from the start: one level.
        assert_eq!(wave(11, out, 7), wave(11, out, 7));
    }
    // Four frames on: three cells away from the start outward, three towards it inward.
    assert!(near(wave(3, true, 4), 1.0));
    assert!(near(wave(5, false, 4), 1.0), "-3 is a crest at 5");
    // Each frame 0.75 of a cell.
    assert!(near(wave(3, true, 0), wave(6, true, 4)));
    assert!(wave(0, true, 1) < 1.0 && near(wave(0, true, 1), wave(0, false, 1)));
    // Far along the clock it is where it would be.
    assert!(near(wave(5, true, 32 * 1000 + 4), wave(5, true, 4)));
}

/// A sweep of 20 frames, then a rest of 28; a sweep under way when input stopped ends, the
/// names rest.
#[test]
fn the_sweep_runs_then_rests() {
    assert_eq!(phase(0), Some(0.0));
    assert_eq!(phase(19), Some(1.0));
    assert!(phase(10).is_some_and(|t| t > 0.5 && t < 0.6));
    assert_eq!(phase(20), None);
    assert_eq!(phase(47), None);
    assert_eq!(phase(48), Some(0.0));
    assert_eq!(sweep_end(5), Some(20));
    assert_eq!(sweep_end(48 + 19), Some(68));
    assert_eq!(sweep_end(20), None);
    assert_eq!(finish(7, 7), 7, "input recent");
    assert_eq!(finish(30, 10), 20, "under way: to its end");
    assert_eq!(finish(15, 10), 15);
    assert_eq!(finish(90, 30), 30, "resting: rests");
}
