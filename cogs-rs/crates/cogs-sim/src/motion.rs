//! motion.js: the motion programs probes and LFO discs send synths' and decks' macros. A program is a table read at a
//! phase moving linearly with time (wave.worklet.js motionAt); `Motion::value_at` evaluates it.

use crate::model::*;
use crate::world::World;

/// Which part turns a macro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionFrom {
    Probe(u32),
    Lfo(u32),
}

/// A motion program for one macro of a synth part: value(t) = lo + (hi − lo)·table(ph0 + rate·(t − t0)), linear or
/// stepped, wrapping. `t0` is sim time: the app maps it to a frame as it maps events. `glide` is the smoothing the
/// worklet applies, in seconds (0: its default 3 ms). An empty table means the constant `value` (a ball's probe,
/// streamed: send it again when it changes).
#[derive(Clone, Copy, Debug)]
pub struct Motion<'a> {
    pub target: Part,
    /// 0-based macro slot.
    pub slot: u8,
    pub from: MotionFrom,
    pub table: &'a [f64],
    pub value: f64,
    pub step: bool,
    pub t0: f64,
    pub ph0: f64,
    pub rate: f64,
    pub lo: f64,
    pub hi: f64,
    pub glide: f64,
    /// Changes when the table does (an LFO's `ver`, a probe's geometry).
    pub sig: u64,
}
impl Motion<'_> {
    /// Its value at sim time t (wave.worklet.js motionAt).
    pub fn value_at(&self, t: f64) -> f64 {
        let n = self.table.len();
        let y = if n == 0 {
            self.value
        } else {
            let ph = self.ph0 + self.rate * (t - self.t0);
            let u = (ph - ph.floor()) * n as f64;
            let i = (u.floor() as usize) % n;
            if self.step { self.table[i] } else { self.table[i] + (self.table[(i + 1) % n] - self.table[i]) * (u - u.floor()) }
        };
        self.lo + (self.hi - self.lo) * y
    }
    /// Whether this program continues `old` without a jump (postMotions' test for not posting again).
    pub fn same_as(&self, old: &Motion) -> bool {
        if old.from != self.from || old.sig != self.sig || old.rate != self.rate || old.lo != self.lo || old.hi != self.hi || old.step != self.step {
            return false;
        }
        if self.table.is_empty() {
            return old.value == self.value;
        }
        let at = old.ph0 + old.rate * (self.t0 - old.t0);
        let d = at - self.ph0;
        (d - js_round(d)).abs() < 1e-4
    }
}

impl World {
    /// Every macro a probe or LFO turns on a synth (wave) part or a deck, as programs (motion.js postMotions: the first
    /// for a part's slot wins: LFOs locked to a cog (what were cams) first, then probes, then the other LFOs).
    pub fn motions<'a>(&'a self, out: &mut impl FnMut(Motion<'a>)) {
        let mut seen: Vec<(Part, u8)> = Vec::new();
        let mut take = |m: &Motion| {
            if seen.iter().any(|s| s.0 == m.target && s.1 == m.slot) {
                return false;
            }
            seen.push((m.target, m.slot));
            true
        };
        let lfo = |l: &'a crate::lfo::Lfo, out: &mut dyn FnMut(Motion<'a>), take: &mut dyn FnMut(&Motion) -> bool| {
            for k in l.more.iter().filter(|k| self.takes_macros(k.to)) {
                let mo = self.lfo_program(l, k.to, k.macro_);
                if take(&mo) {
                    out(mo);
                }
            }
        };
        for l in self.lfos.iter().filter(|l| l.lock_ix.is_some()) {
            lfo(l, &mut *out, &mut take);
        }
        for pr in &self.probes {
            for (target, mac) in pr.to.map(|t| (t, pr.macro_)).into_iter().chain(pr.more.iter().map(|l| (l.to, l.macro_))) {
                if let Some(mo) = self.probe_program_to(pr, target, mac) {
                    if take(&mo) {
                        out(mo);
                    }
                }
            }
        }
        for l in self.lfos.iter().filter(|l| l.lock_ix.is_none()) {
            lfo(l, &mut *out, &mut take);
        }
    }
    /// The value a part's macro slot (0-based) is turned to at sim time t, if a probe or LFO turns it.
    pub fn macro_value(&self, target: Part, slot: u8, t: f64) -> Option<f64> {
        let mut v = None;
        self.motions(&mut |m| {
            if v.is_none() && m.target == target && m.slot == slot {
                v = Some(m.value_at(t));
            }
        });
        v
    }
}
