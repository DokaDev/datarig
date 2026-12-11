//! The lit lines' motion, a source of motion ([`crate::app::animation`]): along each line the
//! focus lights, three cells of four are drawn lit and the fourth as an unlit line, and the
//! pattern moves one cell every [`STEP`] the way the key points, from the referencing table to
//! the referenced one (on a terminal of 24-bit colours a soft wave in its place, see
//! [`super::shimmer`]). The glyphs stay as they are (a dashed line still means a link the server
//! does not check on every row). The same clock sweeps a band across the lit names.

use super::shimmer;
use crate::app::animation::{IDLE, Motion};
use crate::app::hover::PointerOn;
use crate::app::tabs::TableRef;
use crate::app::{App, Focus};
use datarig_core::relations::Node;
use std::time::{Duration, Instant};

/// One frame of the dash every this long: eight a second, a round of four cells in half a
/// second.
pub const STEP: Duration = Duration::from_millis(125);

/// The lines' motion as last drawn: the start, the focus and the card or lines under the
/// pointer it moves for, and its clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub start: TableRef,
    pub focus: Option<Node>,
    pub hover: Option<PointerOn>,
    pub motion: Motion,
}

/// Whether a lit line's cell `d` cells along it from the starting card is in the dash at
/// frame `frame` (the fourth cell of each four is not). `outward`: the dash moves away from
/// the starting card.
pub fn in_dash(d: usize, outward: bool, frame: u64) -> bool {
    let frame = (frame % 4) as usize;
    let at = if outward { d + 4 - frame } else { d + frame };
    at % 4 != 3
}

impl App {
    /// The frames to draw now on the active Relations tab, whose view shows a lit line when
    /// `lit`: the lines' ([`STEP`]) and the names' sweep ([`shimmer::STEP`]). `None` draws the
    /// lit lines whole and the names still (no lit line, animations off, or the view not in
    /// use: the focus elsewhere, a dialog over it). After a minute without input the lines' frame
    /// it stopped on, and a sweep under way then goes on to its end. A new start, focus or card
    /// or lines under the pointer starts both over.
    pub(crate) fn relations_flow_frame(&mut self, lit: bool) -> Option<(u64, u64)> {
        let now = self.now();
        let (at, on) = (self.animation_at(now), self.animations_on() && self.relations_seen());
        let hover =
            self.pointer_hover().filter(|p| matches!(p, PointerOn::RelationsCard(_) | PointerOn::RelationsLine(_)));
        let r = self.tab_mut().doc.relations.as_mut()?;
        if !lit {
            r.flow = None;
            return None;
        }
        match r.flow.as_mut() {
            Some(f) if f.start == r.start && f.focus == r.focus && f.hover == hover => {}
            Some(f) => {
                (f.start, f.focus, f.hover) = (r.start.clone(), r.focus, hover);
                f.motion.restart(now);
            }
            None => r.flow = Some(Flow { start: r.start.clone(), focus: r.focus, hover, motion: Motion::new(now) }),
        }
        let m = r.flow.as_ref()?.motion;
        let sweep = shimmer::finish(m.step(now, shimmer::STEP), m.step(at, shimmer::STEP));
        on.then(|| (m.step(at, STEP), sweep))
    }

    /// The lines move on screen: the view in use (see [`App::relations_seen`]) and drawn with a
    /// lit line.
    pub fn relations_animating(&self) -> bool {
        self.relations_seen() && self.tab().doc.relations.as_ref().is_some_and(|r| r.flow.is_some())
    }

    /// The Relations tab is active with the focus in it, no dialog over it, the explorer not
    /// zoomed over it, and the screen big enough to draw it.
    fn relations_seen(&self) -> bool {
        !self.layout.too_small
            && self.relations_shown()
            && self.focus == Focus::Results
            && !self.overlays.modal()
            && self.zoomed() != Some(Focus::Tree)
    }

    /// Input came back `gap` after motion stopped for want of it: the lines go on from the
    /// frame they held.
    pub(crate) fn relations_flow_resume(&mut self, gap: Duration) {
        let flows = self.tabs.iter_mut().filter_map(|t| t.doc.relations.as_mut()?.flow.as_mut());
        for f in flows {
            f.motion.shift(gap);
        }
    }

    /// When the next frame is due at `now` (whether it is seen aside): the lines' next one, or
    /// the sweep's while a band crosses the names (in their rest, the next sweep's start). After
    /// a minute without input only the frames of a sweep under way then, to its end.
    pub(crate) fn relations_motion_due(&self, now: Instant) -> Option<Instant> {
        let m = self.tab().doc.relations.as_ref()?.flow.as_ref()?.motion;
        let frame = m.step(now, shimmer::STEP);
        if !self.input_recent(now) {
            let held = m.step(self.last_input + IDLE, shimmer::STEP);
            return shimmer::sweep_end(held).filter(|end| frame < *end).map(|_| m.due(now, shimmer::STEP));
        }
        let sweep = match shimmer::sweep_end(frame) {
            Some(_) => m.due(now, shimmer::STEP),
            None => {
                let next = (frame / shimmer::CYCLE + 1) * shimmer::CYCLE;
                let at = u32::try_from(next).ok().and_then(|n| shimmer::STEP.checked_mul(n));
                at.and_then(|d| m.since.checked_add(d)).unwrap_or_else(|| m.due(now, shimmer::STEP))
            }
        };
        Some(m.due(now, STEP).min(sweep))
    }
}
