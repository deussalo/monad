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
pub struct Deck {
    pub sample: String, pub start: f64, pub len: f64, pub hold: bool, pub flip: bool, pub level: f64, pub oct: f64, pub semi: f64,
    /// saved loops (start, length) by pad, up to CUES; a pad may be empty (clearing one never moves the others): a
    /// tap on one plays it from its start at once
    pub cues: Vec<Option<(f64, f64)>>,
    /// the DJ filter: -1 .. 0 low-pass (down to 80 Hz), 0 .. 1 high-pass (up to 10 kHz), 0 off; and its resonance 0 .. 1
    pub filter: f64, pub res: f64,
    /// the three-band isolator: low (under 250 Hz), mid, high (over 2.5 kHz), in dB (EQ_MIN .. EQ_MAX), and each band's kill
    pub eq: [f64; 3], pub kill: [bool; 3],
    /// the loop's start snaps to the sample's transients as it is placed on the waveform (a nudge still fine-tunes)
    pub snap: bool,
    /// keylock: the loop keeps its pitch (its own, moved by oct and semi) whatever the disc's speed; the tempo still
    /// follows the disc
    pub keylock: bool,
    /// loop roll: the loop's first 1/roll played roll times a turn (1 off). The disc keeps its turn, so a roll let go
    /// lands where the whole loop would have been (slip)
    pub roll: f64,
}
/// At most this many cues on a deck.
pub const CUES: usize = 8;
pub const EQ_MIN: f64 = -24.0;
pub const EQ_MAX: f64 = 6.0;
impl Default for Deck {
    fn default() -> Self { Deck { sample: String::new(), start: 0.0, len: 2.0, hold: false, flip: false, level: 0.8, oct: 0.0, semi: 0.0,
        cues: Vec::new(), filter: 0.0, res: 0.0, eq: [0.0; 3], kill: [false; 3], snap: false, keylock: false, roll: 1.0 } }
}
impl Deck {
    /// Keep the loop now on pad k (the list grown to reach it).
    pub fn set_cue(&mut self, k: usize, c: Option<(f64, f64)>) {
        if k >= CUES { return }
        if self.cues.len() <= k { self.cues.resize(k + 1, None) }
        self.cues[k] = c;
        while self.cues.last() == Some(&None) { self.cues.pop(); }
    }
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
            cues: {
                let mut q: Vec<Option<(f64, f64)>> = v.get("cues").and_then(|c| c.as_array()).map(|a| a.iter().take(CUES).map(|c| {
                    let c = c.as_array()?;
                    let (s, l) = (c.first()?.as_f64()?, c.get(1)?.as_f64()?);
                    (s.is_finite() && l.is_finite()).then_some((s.max(0.0), l.max(0.02)))
                }).collect()).unwrap_or_default();
                while q.last() == Some(&None) { q.pop(); }
                q
            },
            filter: f("filter", 0.0).clamp(-1.0, 1.0),
            res: f("res", 0.0).clamp(0.0, 1.0),
            eq: {
                let a = v.get("eq").and_then(|x| x.as_array());
                std::array::from_fn(|i| a.and_then(|a| a.get(i)).and_then(|x| x.as_f64()).filter(|x| x.is_finite()).unwrap_or(0.0).clamp(EQ_MIN, EQ_MAX))
            },
            kill: {
                let a = v.get("kill").and_then(|x| x.as_array());
                std::array::from_fn(|i| a.and_then(|a| a.get(i)).and_then(|x| x.as_bool()).unwrap_or(false))
            },
            snap: v.get("snap").and_then(|x| x.as_bool()).unwrap_or(false),
            keylock: v.get("keylock").and_then(|x| x.as_bool()).unwrap_or(false),
            roll: f("roll", 1.0).round().clamp(1.0, 64.0),
        }
    }
    pub fn to_json(&self) -> Value {
        let mut j = json!({"sample": self.sample, "start": self.start, "len": self.len, "hold": self.hold, "flip": self.flip, "level": self.level, "oct": self.oct, "semi": self.semi});
        // only what is not the default, so a plain deck saves as before
        if let Some(o) = j.as_object_mut() {
            // an empty pad as null (cues past the last set one are not saved)
            let n = self.cues.iter().rposition(|c| c.is_some()).map_or(0, |i| i + 1);
            if n > 0 { o.insert("cues".into(), json!(self.cues[..n].iter().map(|c| c.map_or(Value::Null, |c| json!([c.0, c.1]))).collect::<Vec<_>>())); }
            if self.filter != 0.0 { o.insert("filter".into(), json!(self.filter)); }
            if self.res != 0.0 { o.insert("res".into(), json!(self.res)); }
            if self.eq != [0.0; 3] { o.insert("eq".into(), json!(self.eq)); }
            if self.kill != [false; 3] { o.insert("kill".into(), json!(self.kill)); }
            if self.snap { o.insert("snap".into(), json!(true)); }
            if self.keylock { o.insert("keylock".into(), json!(true)); }
            if self.roll != 1.0 { o.insert("roll".into(), json!(self.roll)); }
        }
        j
    }
    /// Each band's gain (linear; a killed band 0).
    pub fn eq_gains(&self) -> [f64; 3] { std::array::from_fn(|i| if self.kill[i] { 0.0 } else { 10f64.powf(self.eq[i] / 20.0) }) }
    /// The re-pitch in semitones.
    pub fn pitch(&self) -> f64 { self.oct * 12.0 + self.semi }
    fn dir(&self) -> f64 { if self.flip { -1.0 } else { 1.0 } }
    /// The roll's divisor (1 when off).
    pub fn roll_n(&self) -> f64 { if self.roll.is_finite() { self.roll.max(1.0) } else { 1.0 } }
    /// The slice heard: the loop's length over the roll (never under 0.02 s).
    pub fn heard_len(&self) -> f64 { (self.len / self.roll_n()).max(0.02) }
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
            let (dir, n) = c.deck().map_or((1.0, 1.0), |d| (d.dir(), d.roll_n()));
            // the stylus: where the reader crosses the disc's middle radius, else the angle of the reader's middle
            let phi = crossing(c.x, c.y, c.radius() * GROOVE, rd)
                .unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - c.y).atan2((rd.x1 + rd.x2) / 2.0 - c.x));
            let (t0, th, rate) = if self.clock.paused || c.w == 0.0 { (self.clock.sim_t, self.render_th(ci), 0.0) } else { (self.clock.sim_t, c.th, dir * c.w / TAU) };
            // a roll plays the slice n times a turn: the audio's loop is the slice (play.rs), its phase n times the disc's
            out(DeckMotion { reader: rd.id, t0, ph0: n * dir * (th - phi) / TAU, rate: n * rate, held: self.deck_held.contains(&c.id) });
        }
    }
    /// Where each reader on deck c is in its sample now, as drawn (seconds into the sample, in the loop).
    pub fn deck_playheads(&self, c: usize) -> Vec<f64> {
        let Some(cg) = self.cogs.get(c) else { return Vec::new() };
        let Some(d) = cg.deck() else { return Vec::new() };
        let th = self.render_th(c);
        self.readers.iter().filter(|rd| self.reader_deck(rd) == Some(c)).map(|rd| {
            let phi = crossing(cg.x, cg.y, cg.radius() * GROOVE, rd).unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - cg.y).atan2((rd.x1 + rd.x2) / 2.0 - cg.x));
            let ph = d.roll_n() * d.dir() * (th - phi) / TAU;
            d.start + (ph - ph.floor()) * d.len / d.roll_n()
        }).collect()
    }
    /// The first reader's place on deck c in turns of the disc (as drawn, unwrapped as the angle is: 0 .. 1 is one
    /// pass of the whole loop), if a reader is on it.
    pub fn deck_phase(&self, c: usize) -> Option<f64> {
        let cg = self.cogs.get(c)?;
        let d = cg.deck()?;
        let th = self.render_th(c);
        let rd = self.readers.iter().find(|rd| self.reader_deck(rd) == Some(c))?;
        let phi = crossing(cg.x, cg.y, cg.radius() * GROOVE, rd).unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - cg.y).atan2((rd.x1 + rd.x2) / 2.0 - cg.x));
        Some(d.dir() * (th - phi) / TAU)
    }
    /// Cue k of deck c: its loop now, played from its start at once (the record turned so the first reader is at the
    /// loop's seam, as heard: the audio jumps there with a short crossfade).
    pub fn deck_cue(&mut self, c: usize, k: usize) -> bool {
        let Some(mut d) = self.cogs.get(c).and_then(|cg| cg.deck()) else { return false };
        let Some(&Some((start, len))) = d.cues.get(k) else { return false };
        d.start = start; d.len = len;
        self.cogs[c].set_deck(&d);
        let cg = &self.cogs[c];
        let (cx, cy, rad, w) = (cg.x, cg.y, cg.radius(), cg.w);
        let Some(rd) = self.readers.iter().find(|rd| self.reader_deck(rd) == Some(c)) else { return true };
        let phi = crossing(cx, cy, rad * GROOVE, rd).unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - cy).atan2((rd.x1 + rd.x2) / 2.0 - cx));
        let lead = self.clock.sim_t - self.clock.view;
        let lead = if lead.is_finite() { lead } else { 0.0 };
        self.set_phase(c, crate::wrap(phi - w * lead));
        true
    }
    /// A finger has deck c at angle `a` (radians, as drawn, unwrapped along its travel), or lets go of it there: each
    /// reader on it hears that place a touch delay from now.
    pub fn deck_touch(&mut self, c: usize, a: f64, release: bool) {
        let Some(cg) = self.cogs.get(c) else { return };
        let (id, dir, n, cx, cy, rad, w) = (cg.id, cg.deck().map_or(1.0, |d| d.dir()), cg.deck().map_or(1.0, |d| d.roll_n()), cg.x, cg.y, cg.radius(), cg.w);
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
            self.touches.push(DeckTouch { reader: rd.id, t, ph: n * dir * (a - phi) / TAU, release });
        }
        if release { self.deck_held.retain(|&x| x != id) } else if !self.deck_held.contains(&id) { self.deck_held.push(id) }
    }
}
