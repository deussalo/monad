//! The LFO disc: a part of its own on the stage (not a cog: no train turns it), running as a low-frequency oscillator
//! and sending its wave to synth macros and deck knobs the way a probe does (`MacroLink`, `MotionFrom::Lfo`, the same
//! motion programs). Its shapes: sine, triangle, saw up, saw down, square, 4 and 8 steps, sample and hold, smooth
//! random, or a drawn profile (a cam's, from an older save). Its rate is free (Hz) or locked to the tempo (bars down to
//! sixteenths, dotted and triplet), from the machine's bpm (120 without a bpm lock): its phase at sim time t is
//! `phase + t / period` cycles, so a synced LFO lines up with the bar, and it stands still while the machine is paused.
//!
//! Locked to a cog (`lock`), it is what a cam was: one cycle a turn of that cog, its phase `phase - turned / TAU`, so it
//! runs with the train, at its speed, and stops when the train does. An older save's cams load as LFOs locked so.
//!
//! The random shapes hold RANDOM_STEPS values, one a cycle, then go round again (each disc its own values, from its id).
//!
//! Saved under `lfos` (only when there are any, so a world without one saves as before):
//! `{"id","x","y","r","shape","sync","rate","phase","lo","hi","more":[{"to":"deck:3","macro":1}, ...]}`, with
//! `"lock": <cog id>` when locked and `"prof": [...]` when its table is not its shape's own (drawn, or a cam's: an
//! older save's cam keeps the table it had, 64 points, under the shape that reads it the same way).

use crate::model::*;
use crate::motion::{Motion, MotionFrom};
use crate::voice::{js_num, num};
use crate::world::World;
use serde_json::{json, Map, Value};

pub const LFO_SHAPES: [&str; 9] = ["sine", "triangle", "saw up", "saw down", "square", "steps 4", "steps 8", "s&h", "smooth"];
/// A profile drawn point by point (kept as it is; not one of LFO_SHAPES).
pub const LFO_DRAWN: &str = "drawn";
/// The most points a drawn profile keeps (the audio side's motion table, cogs_dsp's MOTION_POINTS): a longer one is
/// read over to this many.
pub const LFO_PROF_MAX: usize = 128;
/// Its rates locked to the tempo: a name and its length in beats (`bars` lengths are times the bar's beats).
pub const LFO_SYNCS: [(&str, f64, bool); 16] = [("free", 0.0, false), ("4 bars", 4.0, true), ("2 bars", 2.0, true), ("1 bar", 1.0, true),
    ("1/2.", 3.0, false), ("1/2", 2.0, false), ("1/2T", 4.0 / 3.0, false), ("1/4.", 1.5, false), ("1/4", 1.0, false), ("1/4T", 2.0 / 3.0, false),
    ("1/8.", 0.75, false), ("1/8", 0.5, false), ("1/8T", 1.0 / 3.0, false), ("1/16.", 0.375, false), ("1/16", 0.25, false), ("1/16T", 1.0 / 6.0, false)];
pub const LFO_N: usize = 128;
/// How many values a random shape holds (one a cycle) before it goes round again.
pub const RANDOM_STEPS: usize = 32;
pub const LFO_RATE_MIN: f64 = 0.02;
pub const LFO_RATE_MAX: f64 = 20.0;
pub const LFO_R: f64 = 46.0;

#[derive(Clone, Debug)]
pub struct Lfo {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub r: f64,
    pub shape: String,
    /// "free" (its `rate` in Hz) or one of LFO_SYNCS
    pub sync: String,
    pub rate: f64,
    /// where in its cycle it starts (0 .. 1)
    pub phase: f64,
    pub lo: f64,
    pub hi: f64,
    /// the macros it turns (synths' and decks'), up to MACRO_LINKS
    pub more: Vec<MacroLink>,
    /// the cog it turns with (one cycle a turn), or None: its own rate
    pub lock: Option<u32>,
    /// `lock`'s index, resolved by `relink`
    pub lock_ix: Option<usize>,
    /// its table: one cycle (or RANDOM_STEPS cycles of a random shape), LFO_N points; `ver` bumps when it changes
    pub prof: Vec<f64>,
    pub ver: u32,
}

/// A random value in 0 .. 1 for step k of disc `id` (the same every time).
fn rnd(id: u32, k: usize) -> f64 {
    let mut x = (id as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ (k as u64).wrapping_mul(0xBF58476D1CE4E5B9) ^ 0x94D049BB133111EB;
    x ^= x >> 30; x = x.wrapping_mul(0xBF58476D1CE4E5B9); x ^= x >> 27; x = x.wrapping_mul(0x94D049BB133111EB); x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}
/// Whether a shape is random (its table RANDOM_STEPS cycles long).
pub fn lfo_random(shape: &str) -> bool { matches!(shape, "s&h" | "smooth") }
/// A shape's table for disc `id`: LFO_N points, 0 .. 1.
pub fn lfo_table(shape: &str, id: u32) -> Vec<f64> {
    (0..LFO_N).map(|i| {
        let u = i as f64 / LFO_N as f64;
        let y = match shape {
            "triangle" => 1.0 - (2.0 * u - 1.0).abs(),
            "saw up" => u,
            "saw down" => 1.0 - u,
            "square" => if u < 0.5 { 1.0 } else { 0.0 },
            "steps 4" => (u * 4.0).floor() / 3.0,
            "steps 8" => (u * 8.0).floor() / 7.0,
            "s&h" => rnd(id, (u * RANDOM_STEPS as f64).floor() as usize),
            "smooth" => {
                // a cosine between each value and the next
                let x = u * RANDOM_STEPS as f64;
                let k = x.floor() as usize;
                let f = x - x.floor();
                let (a, b) = (rnd(id, k % RANDOM_STEPS), rnd(id, (k + 1) % RANDOM_STEPS));
                a + (b - a) * (0.5 - 0.5 * (std::f64::consts::PI * f).cos())
            }
            _ => 0.5 - 0.5 * (TAU * u).cos(),
        };
        to_fixed(y, 4)
    }).collect()
}
pub fn new_lfo(id: u32, x: f64, y: f64) -> Lfo {
    Lfo { id, x, y, r: LFO_R, shape: "sine".into(), sync: "1 bar".into(), rate: 1.0, phase: 0.0, lo: 0.0, hi: 1.0, more: Vec::new(), lock: None, lock_ix: None,
        prof: lfo_table("sine", id), ver: 0 }
}
impl Lfo {
    /// Set its shape (its table made anew; "drawn" keeps the table it has).
    pub fn set_shape(&mut self, s: &str) {
        if s == LFO_DRAWN {
            if self.shape == LFO_DRAWN { return }
            // a named shape's table, drawn on from here
            self.shape = s.into();
        } else {
            let s = if LFO_SHAPES.contains(&s) { s } else { "sine" };
            self.shape = s.into();
            self.prof = lfo_table(s, self.id);
        }
        self.ver = self.ver.wrapping_add(1);
    }
    /// A drawn profile (0 .. 1 each, at least two points), its shape "drawn".
    pub fn set_prof(&mut self, prof: Vec<f64>) {
        self.set_table(LFO_DRAWN, prof);
    }
    /// A table of its own under a shape (drawn, or a named one read the same way: stepped or in a line); not for the
    /// random shapes, whose tables are their disc's.
    pub fn set_table(&mut self, shape: &str, prof: Vec<f64>) {
        if prof.len() < 2 || lfo_random(shape) || !(shape == LFO_DRAWN || LFO_SHAPES.contains(&shape)) { return }
        let p: Vec<f64> = prof.into_iter().map(|v| if v.is_finite() { clamp(v, 0.0, 1.0) } else { 0.0 }).collect();
        self.prof = if p.len() <= LFO_PROF_MAX { p } else {
            // the same cycle, read at LFO_PROF_MAX places round it
            let n = p.len();
            (0..LFO_PROF_MAX).map(|i| {
                let x = i as f64 * n as f64 / LFO_PROF_MAX as f64;
                let k = x.floor() as usize;
                p[k % n] + (p[(k + 1) % n] - p[k % n]) * (x - x.floor())
            }).collect()
        };
        self.shape = shape.into();
        self.ver = self.ver.wrapping_add(1);
    }
    /// Its table is not its shape's own: drawn, or a cam's under a named shape (saved with it).
    pub fn custom(&self) -> bool {
        self.shape == LFO_DRAWN || (!lfo_random(&self.shape) && self.prof != lfo_table(&self.shape, self.id))
    }
    pub fn stepped(&self) -> bool { matches!(self.shape.as_str(), "square" | "steps 4" | "steps 8" | "s&h") }
    /// Cycles its table holds.
    pub fn cycles(&self) -> f64 { if lfo_random(&self.shape) { RANDOM_STEPS as f64 } else { 1.0 } }
    /// The table's value at u (0 .. 1 of the table).
    pub fn at(&self, u: f64) -> f64 {
        let t = &self.prof;
        let n = t.len().max(1);
        let x = (u - u.floor()) * n as f64;
        let i = (x.floor() as usize) % n;
        if self.stepped() { t[i] } else { t[i] + (t[(i + 1) % n] - t[i]) * (x - x.floor()) }
    }
}

/// lfoIn: a saved LFO, its values checked.
pub fn lfo_in(j: &Map<String, Value>) -> Lfo {
    let n = |k: &str, d: f64| { let x = js_num(j.get(k)); if x.is_finite() { x } else { d } };
    let mut l = new_lfo(j.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32, n("x", 0.0), n("y", 0.0));
    l.r = clamp(n("r", LFO_R), 20.0, 400.0);
    let shape = j.get("shape").and_then(|s| s.as_str()).unwrap_or("sine");
    l.set_shape(if shape == LFO_DRAWN { "sine" } else { shape });
    // a table of its own (drawn, or a cam's): as saved
    if let Some(Value::Array(p)) = j.get("prof") {
        let s = if shape == LFO_DRAWN { LFO_DRAWN } else { l.shape.as_str() }.to_string();
        l.set_table(&s, p.iter().map(|x| js_num(Some(x))).collect());
    }
    l.ver = 0;
    let sync = j.get("sync").and_then(|s| s.as_str()).unwrap_or("1 bar");
    l.sync = if LFO_SYNCS.iter().any(|s| s.0 == sync) { sync.into() } else { "1 bar".into() };
    l.rate = clamp(n("rate", 1.0), LFO_RATE_MIN, LFO_RATE_MAX);
    l.phase = clamp(n("phase", 0.0), 0.0, 1.0);
    l.lo = clamp(n("lo", 0.0), 0.0, 1.0);
    l.hi = clamp(n("hi", 1.0), 0.0, 1.0);
    l.more = crate::probe::links_in(j.get("more"), crate::MACRO_LINKS);
    // the cog it turns with: kept when that cog is there (`relink`)
    let lock = js_num(j.get("lock"));
    l.lock = (lock.is_finite() && lock >= 0.0).then_some(lock as u32);
    l
}
pub fn lfo_out(l: &Lfo) -> Value {
    let mut o = json!({"id":l.id,"x":num(l.x),"y":num(l.y),"r":num(l.r),"shape":l.shape,"sync":l.sync,"rate":num(l.rate),"phase":num(l.phase),
        "lo":num(l.lo),"hi":num(l.hi),"more":crate::probe::links_out(&l.more)});
    // only when there is one: an LFO of its own rate, a named shape, saves as before
    if let Some(c) = l.lock {
        o["lock"] = json!(c);
    }
    if l.custom() {
        o["prof"] = Value::Array(l.prof.iter().map(|x| num(*x)).collect());
    }
    o
}

impl World {
    /// One cycle of an LFO, in seconds: its rate's, or its division of the bar at the machine's bpm (120 without one).
    pub fn lfo_period(&self, l: &Lfo) -> f64 {
        match LFO_SYNCS.iter().find(|s| s.0 == l.sync) {
            Some(&(_, b, bars)) if b > 0.0 => {
                let bpm = if self.s.bpm > 0.0 { self.s.bpm } else { 120.0 };
                let beats = if bars { b * if self.s.beats > 0.0 { self.s.beats } else { 4.0 } } else { b };
                beats * 60.0 / bpm
            }
            _ => 1.0 / clamp(l.rate, LFO_RATE_MIN, LFO_RATE_MAX),
        }
    }
    /// Where an LFO is at sim time t, as a part of its table (0 .. 1). Locked to a cog: where that cog will have turned
    /// to by t at its speed now.
    pub fn lfo_u(&self, l: &Lfo, t: f64) -> f64 {
        if let Some(ci) = l.lock_ix {
            let c = &self.cogs[ci];
            return self.lfo_u_turned(l, c.th + c.w * (t - self.clock.sim_t), c.turns);
        }
        let u = (l.phase + t / self.lfo_period(l)) / l.cycles();
        u - u.floor()
    }
    /// A locked LFO's place when its cog stands at th after `turns` whole turns: one cycle a turn, read the way the
    /// cog turns past it (a cam's follower: `phase - th / TAU`).
    fn lfo_u_turned(&self, l: &Lfo, th: f64, turns: f64) -> f64 {
        let x = l.phase - th / TAU;
        let cyc = l.cycles();
        let u = if cyc == 1.0 { x } else { (x - turns.rem_euclid(cyc)) / cyc };
        u - u.floor()
    }
    /// Its table's place as drawn (the heard time; standing while paused, where the machine stands).
    pub fn lfo_u_drawn(&self, l: &Lfo) -> f64 {
        match l.lock_ix {
            Some(ci) => self.lfo_u_turned(l, self.render_th(ci), self.cogs[ci].turns),
            None => self.lfo_u(l, self.clock.view),
        }
    }
    /// The cog it turns with, if locked.
    pub fn lfo_cog(&self, l: &Lfo) -> Option<&Cog> { l.lock_ix.map(|ci| &self.cogs[ci]) }
    /// Its reader's place for a value v (0 .. 1): over its centre, out from it as v grows (the face's dot).
    pub fn lfo_reader(l: &Lfo, v: f64) -> (f64, f64) { (l.x, l.y - l.r * (0.3 + 0.55 * v)) }
    /// How its programs move: (t0, ph0, rate) of `Motion`, its table read from ph0 at t0, `rate` tables a second.
    /// Running, from now, where it is now (sent again as time goes, so a program the audio side placed late is put
    /// right); paused, or locked to a cog that stands, it holds where it is drawn. Locked: as a cam's, from where its
    /// cog is, at its cog's speed.
    pub fn lfo_clock(&self, l: &Lfo) -> (f64, f64, f64) {
        let t = self.clock.sim_t;
        let cyc = l.cycles();
        match self.lfo_cog(l) {
            Some(c) if self.clock.paused || c.w == 0.0 => (0.0, self.lfo_u_drawn(l), 0.0),
            Some(c) => (t, self.lfo_u(l, t), -c.w / TAU / cyc),
            None if self.clock.paused => (0.0, self.lfo_u_drawn(l), 0.0),
            None => (t, self.lfo_u(l, t), 1.0 / (self.lfo_period(l) * cyc)),
        }
    }
    /// Lock an LFO to a cog (one cycle a turn), or let it run at its own rate again (None). Its wave stays where it is.
    pub fn lock_lfo(&mut self, id: u32, cog: Option<u32>) -> bool {
        let Some(li) = self.lfos.iter().position(|o| o.id == id) else { return false };
        let ci = match cog {
            Some(c) => match self.cog_ix(c) { Some(ci) => Some(ci), None => return false },
            None => None,
        };
        let u = self.lfo_u_drawn(&self.lfos[li]);
        let cyc = self.lfos[li].cycles();
        let period = self.lfo_period(&self.lfos[li]);
        let l = &mut self.lfos[li];
        l.lock = cog;
        l.lock_ix = ci;
        // the same place in its wave as drawn now, so it doesn't jump
        l.phase = match ci {
            Some(ci) => {
                let c = &self.cogs[ci];
                let th = c.th - c.w * (self.clock.sim_t - self.clock.view);
                let x = u * cyc + th / TAU + if cyc == 1.0 { 0.0 } else { c.turns.rem_euclid(cyc) };
                x - x.floor()
            }
            None => {
                let x = u * cyc - self.clock.view / period;
                x - x.floor()
            }
        };
        l.ver = l.ver.wrapping_add(1);
        true
    }
    /// Its output (0 .. 1, before lo .. hi) as drawn.
    pub fn lfo_value(&self, l: &Lfo) -> f64 { l.at(self.lfo_u_drawn(l)) }
    /// The program it sends one macro of a part it turns.
    pub fn lfo_program<'a>(&self, l: &'a Lfo, target: Part, mac: i64) -> Motion<'a> {
        let (t0, ph0, rate) = self.lfo_clock(l);
        Motion {
            target, slot: (mac - 1).clamp(0, 7) as u8, from: MotionFrom::Lfo(l.id), table: &l.prof, value: 0.0, step: l.stepped(),
            t0, ph0, rate, lo: l.lo, hi: l.hi, glide: 0.0, sig: l.ver as u64 ^ ((l.id as u64) << 40),
        }
    }
    pub fn add_lfo(&mut self, x: f64, y: f64) -> u32 {
        let id = self.next;
        self.next += 1;
        self.lfos.push(new_lfo(id, x, y));
        id
    }
}
