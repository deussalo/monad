//! The bin: while a part (or a group, or a part carried out of the shelf) is being dragged, a round target in the
//! far-left corner over the shelf, where the Delete button sits. A finger or the dragged part's middle that comes
//! within reach lights it; letting go there removes the part as the Delete button does (an edit, so it undoes), or
//! cancels a placement from the shelf.

use super::gesture::{Gesture, Grip};
use super::*;
use egui::{vec2, Stroke};

/// The target's radius, in stage points: 56 across.
pub(super) const BIN_R: f64 = 28.0;
/// How far past the rim a finger or a part's middle still counts as over it.
const BIN_SLACK: f64 = 14.0;
/// How much the target grows when lit.
const BIN_GROW: f64 = 8.0;

/// The gestures that carry a part about the stage, and so show the bin.
fn carries(g: &Gesture) -> bool {
    match g {
        Gesture::Group { .. } | Gesture::Carry { .. } | Gesture::Cam(_) | Gesture::Probe(_) | Gesture::Arm { .. } | Gesture::ArmBody(_) | Gesture::Belt(_) => true,
        Gesture::Cog { .. } | Gesture::PitBox { .. } => true,
        Gesture::Shelf { mode, .. } => *mode == 1,
        Gesture::Field { edge, .. } => !*edge,
        Gesture::Pad { rim, .. } => !*rim,
        Gesture::Lfo { rim, .. } => !*rim,
        Gesture::Span { end, .. } => *end == 0,
        // a deck's stylus, but its last (which always stays)
        Gesture::Stylus { last, .. } => !*last,
        _ => false,
    }
}

impl Stage {
    /// The bin's middle, in stage points.
    pub(super) fn bin_at(&self) -> (f64, f64) {
        (8.0 + BIN_R, self.shelf_top() - 80.0)
    }
    pub(super) fn near_bin(&self, s: (f64, f64)) -> bool {
        dist(s, self.bin_at()) <= BIN_R + BIN_SLACK
    }
    /// A part is being dragged for real (not a tap): the bin is up.
    pub(super) fn bin_shown(&self) -> bool {
        self.grip.is_some() || self.gesture.as_ref().map_or(false, |a| a.moved && carries(&a.g))
    }
    /// Where a moved part is let go of to go: over the shelf, or over the bin (which this lights).
    pub(super) fn scrap_at(&mut self, s: (f64, f64)) -> bool {
        let hot = self.bin_live && self.near_bin(s);
        self.bin_hot |= hot;
        hot || self.off_stage(s)
    }
    /// After a move: the dragged part's own middle may reach the bin when the finger does not. Arms the bin once the
    /// finger and the part have both been out of reach (a part dragged from under the bin is not lit at once).
    pub(super) fn bin_check(&mut self, w: &World, g: &Gesture, s: (f64, f64)) {
        if !carries(g) {
            return;
        }
        let mid = self.dragged(w, g).first().and_then(|o| part_disc(w, *o)).map(|(c, _)| self.to_screen(w, c.0, c.1));
        let near_mid = mid.map_or(false, |m| self.near_bin(m));
        if self.bin_live && near_mid {
            self.bin_hot = true;
            // a carry reads bin_hot at its lift; the rest go by scrap
            if !matches!(g, Gesture::Carry { .. } | Gesture::Shelf { .. }) {
                self.scrap = true;
            }
        }
        if !near_mid && !self.near_bin(s) {
            self.bin_live = true;
        }
    }
    /// After a gesture's move, and its hint said: the bin's own.
    pub(super) fn bin_hint(&mut self, was: bool) {
        if self.bin_hot && !was {
            self.buzz(8);
        }
        if self.bin_hot {
            self.say("drop to delete".into(), true);
        } else if was && self.readout.as_ref().map_or(false, |r| r.0 == "drop to delete") {
            self.readout = None;
            self.readout_held = false;
        }
    }
    /// The parts the drag carries, the one under the finger first.
    fn dragged(&self, w: &World, g: &Gesture) -> Vec<Sel> {
        match g {
            Gesture::Group { start, .. } => start.iter().map(|s| s.0).collect(),
            Gesture::Cog { id, start, .. } => {
                let mut v = vec![Sel::Cog(*id)];
                v.extend(start.iter().filter(|c| c.0 != *id).map(|c| Sel::Cog(c.0)));
                v
            }
            Gesture::Carry { made, .. } => made.map(gesture::sel_of).into_iter().filter(|s| exists(w, *s)).collect(),
            Gesture::Shelf { inner: Some(i), .. } => self.dragged(w, i),
            g => g.owner().into_iter().collect(),
        }
    }
    fn gripped(g: &Grip) -> Sel {
        match *g {
            Grip::Cog { id, .. } => Sel::Cog(id),
            Grip::Field { id, .. } => Sel::Field(id),
            Grip::Pad { id, .. } => Sel::Pad(id),
            Grip::Lfo { id, .. } => Sel::Lfo(id),
            Grip::Pit { id, .. } => Sel::Pit(id),
            Grip::Arm { id, .. } => Sel::Arm(id),
            Grip::SpanSeated { id, .. } | Grip::SpanFree { reader: true, id, .. } => Sel::Reader(id),
            Grip::SpanFree { id, .. } => Sel::String(id),
        }
    }

    /// Under the chrome: the parts about to go, veiled in the ground and ringed in the danger colour.
    pub(super) fn draw_doomed(&self, p: &egui::Painter, w: &World) {
        if !self.bin_hot || !self.bin_shown() {
            return;
        }
        // a stylus about to go: its arm veiled and ringed
        if let (None, Some(Active { g: Gesture::Stylus { id, k, .. }, .. })) = (&self.grip, &self.gesture) {
            if let Some((n, piv)) = w.cog(*id).and_then(|c| self.stylus_arm(w, c, *k)) {
                let (a, b) = (self.scr(n), self.scr(piv));
                let at = a + (b - a) / 2.0;
                let rr = (a - b).length() / 2.0 + 10.0;
                p.circle_filled(at, rr, alpha(pal().bg, 0.6));
                p.circle_stroke(at, rr, Stroke::new(1.5, alpha(pal().bad, 0.9)));
            }
            return;
        }
        let parts = match (&self.grip, &self.gesture) {
            (Some(g), _) => vec![Stage::gripped(&g.hand)],
            (None, Some(a)) => self.dragged(w, &a.g),
            _ => return,
        };
        let z = w.s.zoom;
        for o in parts {
            let Some((c, r)) = part_disc(w, o) else { continue };
            let at = self.scr(self.to_screen(w, c.0, c.1));
            let rr = (r * z + 4.0) as f32;
            p.circle_filled(at, rr, alpha(pal().bg, 0.6));
            p.circle_stroke(at, rr, Stroke::new(1.5, alpha(pal().bad, 0.9)));
        }
    }
    /// The bin itself, over everything: quiet, then grown and lit in the danger colour with a part over it.
    pub(super) fn draw_bin(&mut self, p: &egui::Painter) {
        let shown = self.bin_shown();
        let dt = (self.now - self.bin_t).clamp(0.0, 0.1) as f32;
        self.bin_t = self.now;
        let step = |v: f32, to: f32, rate: f32| v + (to - v) * (1.0 - (-dt * rate).exp());
        self.bin_a = if shown { step(self.bin_a, 1.0, 18.0) } else { 0.0 };
        self.bin_k = if shown { step(self.bin_k, if self.bin_hot { 1.0 } else { 0.0 }, 22.0) } else { 0.0 };
        if !shown {
            return;
        }
        let (a, k) = (self.bin_a.max(0.05), self.bin_k);
        let c = self.scr(self.bin_at());
        let r = (BIN_R * (0.8 + 0.2 * a as f64) + BIN_GROW * k as f64) as f32;
        if k > 0.01 {
            p.circle_filled(c, r + 6.0 * k, alpha(pal().bad, 0.22 * k * a));
        }
        // lit, it thins so the dimmed part shows through it
        p.circle_filled(c, r, alpha(pal().pad.lerp_to_gamma(pal().bad, k), (0.94 - 0.4 * k) * a));
        p.circle_stroke(c, r, Stroke::new(1.0 + k, alpha(pal().line.lerp_to_gamma(pal().bad, k), a)));
        let ink = alpha(pal().dim.lerp_to_gamma(pal().bright, k), a);
        let s = 24.0 + 6.0 * k;
        let ir = Rect::from_center_size(c, vec2(s, s));
        self.icons.paint(p, "Trash", false, ir, ink);
    }
}

/// A part's middle and a radius that covers it, in world units; None for what has no body of its own to veil (a cam,
/// a probe, a belt).
pub(super) fn part_disc(w: &World, o: Sel) -> Option<((f64, f64), f64)> {
    let seg = |x1: f64, y1: f64, x2: f64, y2: f64| (((x1 + x2) / 2.0, (y1 + y2) / 2.0), ((x2 - x1).hypot(y2 - y1) / 2.0).max(8.0));
    match o {
        Sel::Cog(i) => w.cog(i).map(|c| ((c.x, c.y), c.radius())),
        Sel::Pad(i) => w.pads.iter().find(|p| p.id == i).map(|p| ((p.x, p.y), p.r)),
        Sel::Pit(i) => w.pits.iter().find(|p| p.id == i).map(|p| ((p.x, p.y), p.w.hypot(p.h) / 2.0)),
        Sel::Field(i) => w.fields.iter().find(|p| p.id == i).map(|p| ((p.x, p.y), p.r)),
        Sel::Lfo(i) => w.lfos.iter().find(|p| p.id == i).map(|p| ((p.x, p.y), p.r)),
        Sel::Reader(i) => w.readers.iter().find(|r| r.id == i).map(|r| seg(r.x1, r.y1, r.x2, r.y2)),
        Sel::String(i) => w.strings.iter().find(|r| r.id == i).map(|r| seg(r.x1, r.y1, r.x2, r.y2)),
        Sel::Arm(i) => {
            let ai = w.arms.iter().position(|a| a.id == i)?;
            Some((w.arm_tip(ai), 10.0))
        }
        _ => None,
    }
}
