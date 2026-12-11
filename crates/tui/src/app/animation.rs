//! Motion on screen (`[ui] animations`): what decides whether something may move, and the
//! clock that says which frame to draw and when the next one is due.
//!
//! An animation runs a timer only while it is seen and used, so an idle screen wakes nothing.
//! A source of motion plugs in with three parts:
//!
//! - its visibility check: a method of [`App`] that says whether its moving part is on screen
//!   now (the tab active, the focus there, no dialog over it, ...);
//! - a [`Motion`], kept with what it animates and restarted ([`Motion::restart`]) when that
//!   changes, so the motion starts from its first frame;
//! - its frame period: the drawing asks [`Motion::step`] which frame to draw at
//!   [`App::animation_at`] (so a motion stopped for want of input holds its last frame), and
//!   the timer [`Motion::due`] when the next one is. While its check fails it draws as if it
//!   did not move at all.
//!
//! When input comes back after motion stopped, [`App::input_came`] shifts each source's
//! motion by the time it stood still ([`Motion::shift`]), so it goes on from the frame it
//! held; a new source shifts its own there too.
//!
//! [`App::animation_due`] combines the sources: the earliest next frame of those whose check
//! holds, while [`App::animations_on`] allows. A source stops when [`App::input_recent`] no
//! longer holds, past at most the end of a movement under way then (a band sweeping the
//! Relations view's names ends its sweep, so the frame left on screen is a still one). A new source adds its
//! deadline there; the event loop's timer ([`App::next_tick`]) takes it from there.

use super::App;
use datarig_core::config::Animations;
use std::time::{Duration, Instant};

/// Motion stops this long after the last key or mouse event (the frame on screen holds and
/// nothing wakes for it); the next event starts it again.
pub const IDLE: Duration = Duration::from_secs(60);

/// The clock of one animation: frames of a fixed period counted from `since`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    pub since: Instant,
}

impl Motion {
    /// A motion at its first frame at `now`.
    pub fn new(now: Instant) -> Self {
        Self { since: now }
    }

    /// Back to the first frame, at `now`.
    pub fn restart(&mut self, now: Instant) {
        self.since = now;
    }

    /// The frame to draw at `now`, frames `frame` long (0 until the first period has passed).
    pub fn step(&self, now: Instant, frame: Duration) -> u64 {
        let nanos = frame.as_nanos().max(1);
        u64::try_from(now.saturating_duration_since(self.since).as_nanos() / nanos).unwrap_or(u64::MAX)
    }

    /// The motion stood still for `gap`: its frames count from that much later.
    pub fn shift(&mut self, gap: Duration) {
        self.since = self.since.checked_add(gap).unwrap_or(self.since);
    }

    /// When the frame after the one at `now` starts: the next whole period after `since`,
    /// always after `now`.
    pub fn due(&self, now: Instant, frame: Duration) -> Instant {
        let nanos = frame.as_nanos().max(1);
        let elapsed = now.saturating_duration_since(self.since).as_nanos();
        let next = (elapsed / nanos).saturating_add(1).saturating_mul(nanos);
        let at = u64::try_from(next).ok().and_then(|n| self.since.checked_add(Duration::from_nanos(n)));
        let soonest = now.checked_add(frame.max(Duration::from_nanos(1))).unwrap_or(now);
        at.filter(|at| *at > now).unwrap_or(soonest)
    }
}

impl App {
    /// `[ui] animations` as it applies now: `auto` is on, except in a remote session, where
    /// each frame crosses the network.
    pub fn animations_on(&self) -> bool {
        match self.prefs.animations {
            Animations::On => true,
            Animations::Off => false,
            Animations::Auto => !self.remote_session(),
        }
    }

    /// A key or mouse event came in the last [`IDLE`] before `now`.
    pub fn input_recent(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_input) < IDLE
    }

    /// The moment what moves is drawn at, at `now`: `now`, or the moment motion stopped when
    /// no input came for [`IDLE`], so a frame drawn after that is the one it stopped on.
    pub fn animation_at(&self, now: Instant) -> Instant {
        now.min(self.last_input + IDLE)
    }

    /// When the next frame of something moving on screen is due at `now`: the earliest of
    /// the sources seen now, while animations are on and the user is there (or a source
    /// finishes what it was doing when they left). `None`: nothing moves, no timer.
    pub fn animation_due(&self, now: Instant) -> Option<Instant> {
        if !self.animations_on() {
            return None;
        }
        // Each source: its visibility check, then its motion's next frame (after a minute
        // without input, only one that finishes what was under way).
        let relations = self.relations_animating().then(|| self.relations_motion_due(now)).flatten();
        [relations].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datarig_core::config::Config;
    use datarig_i18n::Lang;
    use std::sync::{Arc, Mutex};

    const FRAME: Duration = Duration::from_millis(125);

    #[test]
    fn a_motion_counts_whole_frames_and_wakes_at_the_next_boundary() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        assert_eq!(m.step(t0, FRAME), 0);
        assert_eq!(m.due(t0, FRAME), t0 + FRAME);
        let just_before = t0 + FRAME - Duration::from_nanos(1);
        assert_eq!(m.step(just_before, FRAME), 0);
        assert_eq!(m.due(just_before, FRAME), t0 + FRAME);
        assert_eq!(m.step(t0 + FRAME, FRAME), 1, "a boundary starts the next frame");
        assert_eq!(m.due(t0 + FRAME, FRAME), t0 + FRAME * 2);
        assert_eq!(m.step(t0 + FRAME * 9 + FRAME / 2, FRAME), 9);
        assert_eq!(m.due(t0 + FRAME * 9 + FRAME / 2, FRAME), t0 + FRAME * 10);
        let later = t0 + FRAME * 3;
        m.restart(later);
        assert_eq!(m.step(later, FRAME), 0, "restarted at its first frame");
        assert_eq!(m.due(later, FRAME), later + FRAME);
        assert_eq!(m.step(t0, FRAME), 0, "a time before it is its first frame");
        m.shift(FRAME * 2);
        assert_eq!(m.since, later + FRAME * 2, "shifted by the time it stood still");
    }

    #[test]
    fn the_next_frame_is_never_in_the_past() {
        let t0 = Instant::now();
        let m = Motion::new(t0);
        let tiny = Duration::from_nanos(1);
        for elapsed in [Duration::from_secs(100), Duration::from_secs(10_000_000)] {
            let now = t0 + elapsed;
            let due = m.due(now, tiny);
            assert!(due > now && due <= now + tiny, "{elapsed:?}");
        }
        assert_eq!(m.due(t0, Duration::ZERO), t0 + tiny, "a zero frame still moves on");
    }

    /// An app on a clock the test moves.
    fn app() -> (App, Arc<Mutex<Instant>>) {
        let mut app = App::new(&Config::default(), None, Lang::En);
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = now.clone();
        app.set_clock(Arc::new(move || *clock.lock().unwrap()));
        app.set_env_lookup(Arc::new(|_: &str| None));
        (app, now)
    }

    #[test]
    fn the_setting_resolves_auto_by_the_session() {
        let (mut app, _) = app();
        assert_eq!(app.prefs.animations, Animations::Auto);
        assert!(app.animations_on(), "auto, a local session");
        app.set_env_lookup(Arc::new(|k: &str| (k == "SSH_TTY").then(|| "/dev/pts/1".into())));
        assert!(!app.animations_on(), "auto, a remote session");
        app.prefs.animations = Animations::On;
        assert!(app.animations_on(), "on, even remote");
        app.set_env_lookup(Arc::new(|_: &str| None));
        app.prefs.animations = Animations::Off;
        assert!(!app.animations_on(), "off, even local");
    }

    #[test]
    fn input_is_recent_for_a_minute() {
        let (mut app, clock) = app();
        let t0 = *clock.lock().unwrap();
        assert!(app.input_recent(t0), "the launch counts as input");
        assert!(app.input_recent(t0 + IDLE - Duration::from_millis(1)));
        assert!(!app.input_recent(t0 + IDLE), "a minute without input");
        assert_eq!(app.animation_due(t0 + IDLE), None);
        let half = t0 + IDLE / 2;
        assert_eq!(app.animation_at(half), half, "drawn at the time while input is recent");
        assert_eq!(app.animation_at(t0 + IDLE + Duration::from_secs(1)), t0 + IDLE, "then held");
        assert_eq!(app.animation_at(t0 + IDLE * 2), t0 + IDLE);
        *clock.lock().unwrap() = t0 + IDLE * 2;
        app.input_came();
        assert!(app.input_recent(t0 + IDLE * 2));
        assert_eq!(app.animation_at(t0 + IDLE * 2), t0 + IDLE * 2);
        assert!(!app.input_recent(t0 + IDLE * 3));
    }

    #[test]
    fn nothing_moving_needs_no_frame() {
        let (app, clock) = app();
        let now = *clock.lock().unwrap();
        assert_eq!(app.animation_due(now), None, "no source on screen");
    }
}
