//! The lit lines' dash, a source of motion ([`crate::app::animation`]): along each line the
//! focus lights, three cells of four are drawn lit and the fourth as an unlit line, and the
//! pattern moves one cell every [`STEP`] the way the key points, from the referencing table to
//! the referenced one. The glyphs stay as they are (a dashed line still means a link the server
//! does not check on every row).

use crate::app::animation::Motion;
use crate::app::tabs::TableRef;
use crate::app::{App, Focus};
use datarig_core::relations::Node;
use std::time::{Duration, Instant};

/// One frame of the dash every this long: eight a second, a round of four cells in half a
/// second.
pub const STEP: Duration = Duration::from_millis(125);

/// The dash as last drawn: the start and the focus it moves for, and its clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub start: TableRef,
    pub focus: Option<Node>,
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
    /// The frame of the dash to draw now on the active Relations tab, whose view shows a lit
    /// line when `lit`: `None` draws the lit lines whole (no lit line, animations off, or the
    /// view not in use: the focus elsewhere, a dialog over it). After a minute without input
    /// the frame it stopped on. A new start or focus starts the dash over.
    pub(crate) fn relations_flow_frame(&mut self, lit: bool) -> Option<u64> {
        let now = self.now();
        let (at, on) = (self.animation_at(now), self.animations_on() && self.relations_seen());
        let r = self.tab_mut().doc.relations.as_mut()?;
        if !lit {
            r.flow = None;
            return None;
        }
        match r.flow.as_mut() {
            Some(f) if f.start == r.start && f.focus == r.focus => {}
            Some(f) => {
                (f.start, f.focus) = (r.start.clone(), r.focus);
                f.motion.restart(now);
            }
            None => r.flow = Some(Flow { start: r.start.clone(), focus: r.focus, motion: Motion::new(now) }),
        }
        let motion = r.flow.as_ref()?.motion;
        on.then(|| motion.step(at, STEP))
    }

    /// The dash is on screen: the view in use (see [`App::relations_seen`]) and drawn with a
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

    /// Input came back `gap` after motion stopped for want of it: the dash goes on from the
    /// frame it held.
    pub(crate) fn relations_flow_resume(&mut self, gap: Duration) {
        let flows = self.tabs.iter_mut().filter_map(|t| t.doc.relations.as_mut()?.flow.as_mut());
        for f in flows {
            f.motion.shift(gap);
        }
    }

    /// When the dash's next frame is due at `now` (whether it is seen aside).
    pub(crate) fn relations_motion_due(&self, now: Instant) -> Option<Instant> {
        let flow = self.tab().doc.relations.as_ref()?.flow.as_ref()?;
        Some(flow.motion.due(now, STEP))
    }
}
