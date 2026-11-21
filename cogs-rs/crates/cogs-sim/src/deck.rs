//! Turntables as the sim sees them: a reader whose voice is a deck plays a loop of a sample, and where the disc stands
//! under the reader is the playhead. One turn of the disc is one pass of the loop (cogs-dsp deck.rs plays it).
//!
//! The deck's settings live in its voice: `sample` (the name it was loaded under; samples are kept in memory by the
//! app, not in the save), `start` and `len` (the loop, in seconds of the sample), `hold` (stopped, loop a slice rather
//! than fall silent), `dir` (which way of the disc's turning plays forward: 1 or -1) and `level`.

use crate::model::*;
use crate::world::World;
use std::f64::consts::TAU;

/// A deck's motion now: the loop phase in turns at sim time `t0`, and turns per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckMotion { pub reader: u32, pub t0: f64, pub ph0: f64, pub rate: f64 }

/// A deck voice's settings, read from its `raw`.
#[derive(Clone, Debug, PartialEq)]
pub struct DeckVoice { pub sample: String, pub start: f64, pub len: f64, pub hold: bool, pub dir: f64, pub level: f64 }
impl DeckVoice {
    pub fn of(v: &Voice) -> DeckVoice {
        let f = |k: &str, d: f64| v.raw.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite()).unwrap_or(d);
        DeckVoice {
            sample: v.raw.get("sample").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            start: f("start", 0.0).max(0.0),
            len: f("len", 2.0).max(0.02),
            hold: v.raw.get("hold").and_then(|x| x.as_bool()).unwrap_or(false),
            dir: if f("dir", 1.0) < 0.0 { -1.0 } else { 1.0 },
            level: f("level", 0.8).clamp(0.0, 1.5),
        }
    }
}

/// Where a reader meets the circle of radius r about (cx, cy): its world angle.
fn crossing(cx: f64, cy: f64, r: f64, rd: &Reader) -> Option<f64> {
    let (dx, dy, fx, fy) = (rd.x2 - rd.x1, rd.y2 - rd.y1, rd.x1 - cx, rd.y1 - cy);
    let a = dx * dx + dy * dy;
    let b = 2.0 * (fx * dx + fy * dy);
    let d = b * b - 4.0 * a * (fx * fx + fy * fy - r * r);
    if a == 0.0 || d < 0.0 {
        return None;
    }
    for u in [(-b - d.sqrt()) / (2.0 * a), (-b + d.sqrt()) / (2.0 * a)] {
        if (0.0..=1.0).contains(&u) {
            return Some((fy + dy * u).atan2(fx + dx * u));
        }
    }
    None
}

impl World {
    /// Each turntable reader on a disc, with where its loop is now and how fast it runs.
    pub fn decks(&self, out: &mut impl FnMut(DeckMotion)) {
        for rd in &self.readers {
            if rd.voice.kind != VoiceKind::Deck {
                continue;
            }
            let Some(ci) = rd.on_ix.filter(|&i| i < self.cogs.len()) else { continue };
            let c = &self.cogs[ci];
            let rings = c.track.as_ref().map_or(1, |t| t.rings().max(1));
            // the stylus: where the reader crosses the disc's middle ring, else the angle of the reader's middle (a reader
            // short of that ring, or lying along a radius)
            let phi = crossing(c.x, c.y, c.ring_r(((rings - 1) / 2) as f64), rd)
                .unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - c.y).atan2((rd.x1 + rd.x2) / 2.0 - c.x));
            let dir = DeckVoice::of(&rd.voice).dir;
            let (t0, th, rate) = if self.clock.paused || c.w == 0.0 { (self.clock.sim_t, self.render_th(ci), 0.0) } else { (self.clock.sim_t, c.th, dir * c.w / TAU) };
            out(DeckMotion { reader: rd.id, t0, ph0: dir * (th - phi) / TAU, rate });
        }
    }
}
