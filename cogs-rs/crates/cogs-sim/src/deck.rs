//! Turntables as the sim sees them: a deck disc carries a record, a loop cut from a sample, and any reader over it is
//! a stylus: where the disc stands under the reader is the playhead. One turn of the disc is one pass of the loop
//! (cogs-dsp deck.rs plays it). Two readers on one deck are two needles on the same record.
//!
//! The deck's settings live in its track's extra keys, under `deck`: `sample` (the file's name in the samples folder;
//! the sound itself is never in the save), `start` and `len` (the loop, in seconds of the sample), `hold` (stopped, loop
//! a slice rather than fall silent), `flip` (play forward when the disc turns backwards), `level`, and `oct` and `semi`
//! (re-pitched by that many octaves and semitones, keeping the disc's time).

use crate::model::*;
use crate::world::World;
use serde_json::{json, Map, Value};
use std::f64::consts::TAU;

/// The radius the stylus reads at, as a part of the disc's.
pub const GROOVE: f64 = 0.62;

/// A deck's motion now under one reader: the loop phase in turns at sim time `t0`, and turns per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckMotion { pub reader: u32, pub t0: f64, pub ph0: f64, pub rate: f64, pub held: bool }

/// Where a finger has a deck's record under one reader: the loop phase (turns, unwrapped along the finger's travel) to
/// be heard at sim time `t`; `release` as it lifts. Queued in `World::touches` for the audio side to take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckTouch { pub reader: u32, pub t: f64, pub ph: f64, pub release: bool }
/// How far ahead of the audio a finger's place is stamped (seconds): about one UI frame and one audio block, so the
/// next point is nearly always there before the record reaches the last one.
pub const TOUCH_AHEAD: f64 = 0.025;
/// At most this many touch points wait for the audio side (a stalled audio thread drops the oldest).
const TOUCH_QUEUE: usize = 256;

/// A deck disc's record.
#[derive(Clone, Debug, PartialEq)]
pub struct Deck { pub sample: String, pub start: f64, pub len: f64, pub hold: bool, pub flip: bool, pub level: f64, pub oct: f64, pub semi: f64 }
impl Default for Deck {
    fn default() -> Self { Deck { sample: String::new(), start: 0.0, len: 2.0, hold: false, flip: false, level: 0.8, oct: 0.0, semi: 0.0 } }
}
impl Deck {
    pub fn from_json(v: &Value) -> Deck {
        let d = Deck::default();
        let f = |k: &str, d: f64| v.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite()).unwrap_or(d);
        Deck {
            sample: v.get("sample").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            start: f("start", d.start).max(0.0),
            len: f("len", d.len).max(0.02),
            hold: v.get("hold").and_then(|x| x.as_bool()).unwrap_or(false),
            flip: v.get("flip").and_then(|x| x.as_bool()).unwrap_or(false),
            level: f("level", d.level).clamp(0.0, 1.5),
            oct: f("oct", 0.0).round().clamp(-3.0, 3.0),
            semi: f("semi", 0.0).round().clamp(-12.0, 12.0),
        }
    }
    pub fn to_json(&self) -> Value {
        json!({"sample": self.sample, "start": self.start, "len": self.len, "hold": self.hold, "flip": self.flip, "level": self.level, "oct": self.oct, "semi": self.semi})
    }
    /// The re-pitch in semitones.
    pub fn pitch(&self) -> f64 { self.oct * 12.0 + self.semi }
    fn dir(&self) -> f64 { if self.flip { -1.0 } else { 1.0 } }
}

impl Cog {
    /// Its record, if it is a deck disc.
    pub fn deck(&self) -> Option<Deck> { self.track.as_ref()?.extra.get("deck").map(Deck::from_json) }
    pub fn is_deck(&self) -> bool { self.track.as_ref().map_or(false, |t| t.extra.contains_key("deck")) }
    /// Make it a deck disc with this record (a disc only; a plain cog has nowhere to keep one).
    pub fn set_deck(&mut self, d: &Deck) {
        if let Some(t) = self.track.as_mut() { t.extra.insert("deck".into(), d.to_json()); }
    }
}
/// A fresh deck disc's track: one ring (the stylus line), no dots, the record.
pub fn deck_track() -> Track {
    let mut extra = Map::new();
    extra.insert("deck".into(), Deck::default().to_json());
    Track { range: 1.0, scale: 0, dots: Vec::new(), extra, ..Track::default() }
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
    /// The deck disc a reader rests on, as an index into `cogs`.
    pub fn reader_deck(&self, rd: &Reader) -> Option<usize> {
        rd.on_ix.filter(|&i| i < self.cogs.len() && self.cogs[i].is_deck())
    }
    /// Each reader on a deck disc, with where its loop is now and how fast it runs.
    pub fn decks(&self, out: &mut impl FnMut(DeckMotion)) {
        for rd in &self.readers {
            let Some(ci) = self.reader_deck(rd) else { continue };
            let c = &self.cogs[ci];
            let dir = c.deck().map_or(1.0, |d| d.dir());
            // the stylus: where the reader crosses the disc's middle radius, else the angle of the reader's middle
            let phi = crossing(c.x, c.y, c.radius() * GROOVE, rd)
                .unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - c.y).atan2((rd.x1 + rd.x2) / 2.0 - c.x));
            let (t0, th, rate) = if self.clock.paused || c.w == 0.0 { (self.clock.sim_t, self.render_th(ci), 0.0) } else { (self.clock.sim_t, c.th, dir * c.w / TAU) };
            out(DeckMotion { reader: rd.id, t0, ph0: dir * (th - phi) / TAU, rate, held: self.deck_held.contains(&c.id) });
        }
    }
    /// A finger has deck c at angle `a` (radians, as drawn, unwrapped along its travel), or lets go of it there: each
    /// reader on it hears that place a touch delay from now.
    pub fn deck_touch(&mut self, c: usize, a: f64, release: bool) {
        let Some(cg) = self.cogs.get(c) else { return };
        let (id, dir, cx, cy, rad, w) = (cg.id, cg.deck().map_or(1.0, |d| d.dir()), cg.x, cg.y, cg.radius(), cg.w);
        if release {
            // the audio reaches the finger's last place a touch delay from now, and runs on from there as thrown: the
            // disc now is that far short of it, so its program, sent from here on, picks up where the audio is
            let lead = self.clock.sim_t - self.clock.view;
            let lead = if lead.is_finite() { lead } else { 0.0 };
            self.set_phase(c, crate::wrap(a - w * (TOUCH_AHEAD + lead)));
        }
        let t = self.clock.sim_t + TOUCH_AHEAD;
        for rd in &self.readers {
            if self.reader_deck(rd) != Some(c) { continue }
            let phi = crossing(cx, cy, rad * GROOVE, rd).unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - cy).atan2((rd.x1 + rd.x2) / 2.0 - cx));
            if self.touches.len() >= TOUCH_QUEUE { self.touches.remove(0); }
            self.touches.push(DeckTouch { reader: rd.id, t, ph: dir * (a - phi) / TAU, release });
        }
        if release { self.deck_held.retain(|&x| x != id) } else if !self.deck_held.contains(&id) { self.deck_held.push(id) }
    }
}
