//! The lit relations' shimmer, on the clock of the lines' motion ([`super::flow`]): a band of
//! light sweeps left to right across the names of the lit cards and the lit rows, all of them
//! together, then rests; on a terminal of 24-bit colours a soft wave flows along the lit lines
//! in the place of the dash, the way the keys point. Brighter means further from the
//! background, so a name or a line never reads less well than in the lit colour: paler on a dark
//! background, deeper on a light one.

use crate::theme::{ColorDepth, Theme, luminance, nearest};
use ratatui::style::{Color, Modifier, Style};
use std::f32::consts::PI;
use std::time::Duration;

/// One frame of the sweep every this long: two to each frame of the lines' clock.
pub const STEP: Duration = Duration::from_micros(62_500);

/// The frames a sweep takes to cross its texts (1.25 s).
pub const SWEEP: u64 = 20;

/// The frames from the start of one sweep to the next: the sweep, then a rest of 1.75 s.
pub const CYCLE: u64 = 48;

/// Half the band's width, in cells.
const HALF: f32 = 3.0;

/// The band's cells above this level are bold too.
const CORE: f32 = 0.6;

/// Cells from one crest of the wave to the next.
const PERIOD: f32 = 8.0;

/// Cells the wave moves each frame of the lines' clock.
const SPEED: f32 = 0.75;

/// Frames of the lines' clock after which the wave is where it was (24 cells, three crests).
const ROUND: u64 = 32;

/// How far the peaks lie towards white (dark background) or black (light one): the names'
/// on each background, and the lines' (a box glyph is thin and needs a stronger crest).
const NAME_DARK: f32 = 0.6;
const NAME_LIGHT: f32 = 0.5;
const LINE: f32 = 0.75;

/// How far along its sweep the band is at sweep frame `frame`, 0 to 1; `None` while it rests.
pub fn phase(frame: u64) -> Option<f32> {
    let f = frame % CYCLE;
    (f < SWEEP).then(|| f as f32 / (SWEEP - 1) as f32)
}

/// The frame the sweep under way at `frame` ends at (the first of its rest); `None` while it
/// rests.
pub fn sweep_end(frame: u64) -> Option<u64> {
    (frame % CYCLE < SWEEP).then(|| frame - frame % CYCLE + SWEEP)
}

/// The sweep frame to draw: `now` the frame at the time, `held` the one at the moment motion
/// stopped for want of input (the same while input is recent). A sweep under way then goes on
/// to its end, and the names rest.
pub fn finish(now: u64, held: u64) -> u64 {
    sweep_end(held).map_or(held, |end| now.min(end))
}

/// The band's level at cell `k` of a text `w` cells wide, `t` along its sweep (0: before the
/// text, 1: past it): a cosine bump [`HALF`] cells each side of its centre, 1 there and 0 away
/// from it. Its centre crosses each text in the same share of the sweep, whatever its width, so
/// every lit name is swept together.
pub fn band(k: usize, w: usize, t: f32) -> f32 {
    let centre = -HALF + t * (w as f32 - 1.0 + 2.0 * HALF);
    let x = (k as f32 - centre).abs();
    if x >= HALF { 0.0 } else { (1.0 + (PI * x / HALF).cos()) / 2.0 }
}

/// The wave's level on a lit line's cell `d` cells along it from the starting card, at frame
/// `frame` of the lines' clock: 1 on a crest, 0 on a trough, crests [`PERIOD`] cells apart
/// moving [`SPEED`] a frame, away from the starting card when `outward`, towards it otherwise.
/// The lines of a trunk share its cells at one distance, so they wave in step.
pub fn wave(d: usize, outward: bool, frame: u64) -> f32 {
    let at = (frame % ROUND) as f32 * SPEED;
    let x = if outward { d as f32 - at } else { d as f32 + at };
    (1.0 + (2.0 * PI * x / PERIOD).cos()) / 2.0
}

/// How the shimmer brightens the cells it passes over, as the theme and the terminal allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glow {
    /// 24-bit colours: a level mixes a cell's colour towards its peak.
    Blend { dark: bool },
    /// One step brighter, for the cells at half the band or more.
    Step { dark: bool },
}

impl Glow {
    /// The glow of theme `th` on a terminal of `depth`: a blend on 24-bit colours with an RGB lit
    /// colour and background, else a step. A background darker than 0.4 (or not known) is dark.
    pub fn of(th: &Theme, depth: ColorDepth) -> Self {
        let dark = luminance(th.bg).is_none_or(|l| l < 0.4);
        let rgb = matches!((th.relations_lit(), th.bg), (Color::Rgb(..), Color::Rgb(..)));
        match depth == ColorDepth::TrueColor && rgb {
            true => Glow::Blend { dark },
            false => Glow::Step { dark },
        }
    }

    /// The lit lines take the soft wave (else the dash).
    pub fn smooth(self) -> bool {
        matches!(self, Glow::Blend { .. })
    }

    /// What a name's cell drawn in `base` takes at band level `level`, laid over its style;
    /// `None` when the band is not on it. A blend mixes towards the peak (bold above
    /// [`CORE`]); a step takes, from half the band on, the palette colour one step brighter, or
    /// a named colour's bright variant and bold (bold alone for a colour with none).
    pub fn name(self, base: Color, level: f32) -> Option<Style> {
        let core = if level > CORE { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
        match self {
            Glow::Blend { .. } if level <= 0.0 => None,
            Glow::Blend { dark } => {
                let peak = toward(base, dark, if dark { NAME_DARK } else { NAME_LIGHT });
                Some(match base {
                    Color::Rgb(..) => core.fg(mix(base, peak, level)),
                    _ => core,
                })
            }
            Glow::Step { .. } if level < 0.5 => None,
            Glow::Step { dark } => {
                let bold = Style::new().add_modifier(Modifier::BOLD);
                Some(match base {
                    Color::Rgb(r, g, b) => core.fg(cube_step(nearest((r, g, b)), dark)),
                    Color::Indexed(i @ 16..=231) => core.fg(cube_step(i, dark)),
                    _ => bright(base).map_or(bold, |c| bold.fg(c)),
                })
            }
        }
    }

    /// The colour of a lit line's cell drawn in `lit` at wave level `level` (the lit colour
    /// itself for a step: those lines dash).
    pub fn line(self, lit: Color, level: f32) -> Color {
        match self {
            Glow::Blend { dark } => mix(lit, toward(lit, dark, LINE), level),
            Glow::Step { .. } => lit,
        }
    }
}

/// `a` mixed `level` (0 to 1) of the way to `b`; `a` when either is not RGB.
fn mix(a: Color, b: Color, level: f32) -> Color {
    let (Color::Rgb(r, g, bl), Color::Rgb(r2, g2, b2)) = (a, b) else { return a };
    let level = level.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * level).round() as u8;
    Color::Rgb(ch(r, r2), ch(g, g2), ch(bl, b2))
}

/// `c` mixed `share` of the way towards white on a dark background, towards black on a light one.
fn toward(c: Color, dark: bool, share: f32) -> Color {
    mix(c, if dark { Color::Rgb(255, 255, 255) } else { Color::Rgb(0, 0, 0) }, share)
}

/// Palette colour `i` one step further from the background: of the cube, every channel a level
/// up on a dark background (a paler tint of the same hue), only the strongest channel(s) a level
/// down on a light one (lowering them all turns orange into red); of the grays, the next one.
fn cube_step(i: u8, dark: bool) -> Color {
    if i >= 232 {
        return Color::Indexed(if dark { i.saturating_add(1) } else { i.saturating_sub(1).max(232) });
    }
    let n = i.saturating_sub(16);
    let mut levels = [n / 36, n / 6 % 6, n % 6];
    let top = levels.iter().copied().max().unwrap_or(0);
    for l in &mut levels {
        match dark {
            true => *l = (*l + 1).min(5),
            false if *l == top => *l = l.saturating_sub(1),
            false => {}
        }
    }
    Color::Indexed(16 + 36 * levels[0] + 6 * levels[1] + levels[2])
}

/// The bright variant of a named colour; `None` for one with none (bright already, white, the
/// terminal's own).
fn bright(c: Color) -> Option<Color> {
    Some(match c {
        Color::Black => Color::DarkGray,
        Color::Red => Color::LightRed,
        Color::Green => Color::LightGreen,
        Color::Yellow => Color::LightYellow,
        Color::Blue => Color::LightBlue,
        Color::Magenta => Color::LightMagenta,
        Color::Cyan => Color::LightCyan,
        Color::Gray => Color::White,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
