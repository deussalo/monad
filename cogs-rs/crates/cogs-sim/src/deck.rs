//! Turntables as the sim sees them: a deck disc carries a record, a loop cut from a sample, and its own styluses (one
//! at least): where the disc stands under a stylus is that stylus's playhead. One turn of the disc is one pass of the
//! loop (cogs-dsp deck.rs plays it). Two styluses on one deck are two needles on the same record. Readers have nothing
//! to do with decks: they never seat on one, nor read one.
//!
//! The deck's settings live in its track's extra keys, under `deck`: `sample` (the file's name in the samples folder;
//! the sound itself is never in the save), `start` and `len` (the loop, in seconds of the sample), `hold` (stopped, loop
//! a slice rather than fall silent), `flip` (play forward when the disc turns backwards), `level`, and `oct` and `semi`
//! (re-pitched by that many octaves and semitones, keeping the disc's time), and `styluses` (each one's angle round the
//! disc, radians on the stage: it stays there as the record turns, and goes with the disc's centre as the disc moves).
//! A save from before styluses has none: a reader seated on the deck becomes its stylus where it crossed the groove,
//! and is gone (`World::migrate_styluses`); with no reader there, the deck gets one stylus at STYLUS_A.

use crate::model::*;
use crate::world::World;
use serde_json::{json, Map, Value};
use std::f64::consts::TAU;

/// The radius the stylus reads at, as a part of the disc's.
pub const GROOVE: f64 = 0.62;

/// Where a new deck's stylus sits: right of the centre (3 o'clock), clear of the speed knob above and the cues below.
pub const STYLUS_A: f64 = 0.0;
/// Where the deck sheet's + puts another stylus: round from the first by each of these turns in order, at the first
/// place no stylus is near. Half a turn first (the left, opposite), then the quarters (below, by the cues; above, by
/// the speed knob), then the eighths.
const STYLUS_PLACES: [f64; 7] = [0.5, 0.25, 0.75, 0.125, 0.375, 0.625, 0.875];
/// At most this many styluses on a deck.
pub const STYLI: usize = 8;
/// The audio side's id for stylus k of deck `cog`: stable while the deck keeps its id and the stylus its place in the
/// list, apart from every part's id (those are small, from one counter).
pub fn stylus_id(cog: u32, k: usize) -> u32 { STYLUS_IDS | (cog << 3) | (k as u32 & 7) }
/// The deck and the stylus an audio id is, if it is a stylus's.
pub fn stylus_of(id: u32) -> Option<(u32, usize)> { (id & STYLUS_IDS != 0).then(|| ((id & !STYLUS_IDS) >> 3, (id & 7) as usize)) }
const STYLUS_IDS: u32 = 1 << 30;

/// A deck's motion now under one stylus (`stylus`, its `stylus_id`): the loop phase in turns at sim time `t0`, and
/// turns per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckMotion { pub stylus: u32, pub t0: f64, pub ph0: f64, pub rate: f64, pub held: bool }

/// Where a finger has a deck's record under one stylus: the loop phase (turns, unwrapped along the finger's travel) to
/// be heard at sim time `t`; `release` as it lifts. Queued in `World::touches` for the audio side to take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckTouch { pub stylus: u32, pub t: f64, pub ph: f64, pub release: bool }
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
    /// the styluses: each one's angle round the disc (radians on the stage, as `atan2` from the centre), one at least
    pub styluses: Vec<f64>,
    /// the macros and their routes to the knobs (deck_mod.rs)
    pub mods: crate::deck_mod::DeckMods,
    /// each cue pad's own settings, by pad (as `cues`; a pad past the end has none): while that cue's loop is the
    /// loop, they stand in for the deck's
    pub cue_mods: Vec<CueMods>,
}
/// A cue's own settings, each one None where the cue follows the deck: a pitch offset in semitones on top of the deck's
/// (so the deck's pitch still moves every cue), and a level, a filter and a resonance in place of the deck's.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct CueMods { pub semi: Option<f64>, pub level: Option<f64>, pub filter: Option<f64>, pub res: Option<f64> }
impl CueMods {
    pub fn any(&self) -> bool { *self != CueMods::default() }
    fn from_json(v: &Value) -> CueMods {
        let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite());
        CueMods { semi: f("semi").map(|x| x.round().clamp(-36.0, 36.0)), level: f("level").map(|x| x.clamp(0.0, 1.5)),
            filter: f("filter").map(|x| x.clamp(-1.0, 1.0)), res: f("res").map(|x| x.clamp(0.0, 1.0)) }
    }
    fn to_json(&self) -> Value {
        if !self.any() { return Value::Null }
        let mut o = Map::new();
        for (k, x) in [("semi", self.semi), ("level", self.level), ("filter", self.filter), ("res", self.res)] {
            if let Some(x) = x { o.insert(k.into(), json!(x)); }
        }
        Value::Object(o)
    }
}
/// At most this many cues on a deck.
pub const CUES: usize = 8;
pub const EQ_MIN: f64 = -24.0;
pub const EQ_MAX: f64 = 6.0;
impl Default for Deck {
    fn default() -> Self { Deck { sample: String::new(), start: 0.0, len: 2.0, hold: false, flip: false, level: 0.8, oct: 0.0, semi: 0.0,
        cues: Vec::new(), filter: 0.0, res: 0.0, eq: [0.0; 3], kill: [false; 3], snap: false, keylock: false, roll: 1.0, styluses: vec![STYLUS_A], cue_mods: Vec::new(), mods: Default::default() } }
}
impl Deck {
    /// Keep the loop now on pad k (the list grown to reach it).
    pub fn set_cue(&mut self, k: usize, c: Option<(f64, f64)>) {
        if k >= CUES { return }
        if self.cues.len() <= k { self.cues.resize(k + 1, None) }
        // a new loop on the pad, or none: its own settings go with the old one
        if self.cues[k] != c { self.set_cue_mods(k, CueMods::default()) }
        self.cues[k] = c;
        while self.cues.last() == Some(&None) { self.cues.pop(); }
    }
    /// Pad k's own settings.
    pub fn cue_mods(&self, k: usize) -> CueMods { self.cue_mods.get(k).copied().unwrap_or_default() }
    pub fn set_cue_mods(&mut self, k: usize, m: CueMods) {
        if k >= CUES { return }
        if self.cue_mods.len() <= k { self.cue_mods.resize(k + 1, CueMods::default()) }
        self.cue_mods[k] = m;
        while self.cue_mods.last().map_or(false, |m| !m.any()) { self.cue_mods.pop(); }
    }
    /// The pad whose loop is the loop now (the first, if two keep the same).
    pub fn active_cue(&self) -> Option<usize> {
        self.cues.iter().position(|q| q.map_or(false, |q| (q.0 - self.start).abs() < 1e-6 && (q.1 - self.len).abs() < 1e-6))
    }
    /// The settings the loop now plays with: the deck's, with its cue's own over them.
    pub fn live_mods(&self) -> CueMods { self.active_cue().map(|k| self.cue_mods(k)).unwrap_or_default() }
    /// The re-pitch heard (semitones): the deck's and its cue's offset.
    pub fn heard_pitch(&self) -> f64 { (self.pitch() + self.live_mods().semi.unwrap_or(0.0)).clamp(-48.0, 48.0) }
    pub fn heard_level(&self) -> f64 { self.live_mods().level.unwrap_or(self.level) }
    pub fn heard_filter(&self) -> f64 { self.live_mods().filter.unwrap_or(self.filter) }
    pub fn heard_res(&self) -> f64 { self.live_mods().res.unwrap_or(self.res) }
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
            cue_mods: {
                let mut m: Vec<CueMods> = v.get("cueMods").and_then(|c| c.as_array()).map(|a| a.iter().take(CUES).map(CueMods::from_json).collect()).unwrap_or_default();
                while m.last().map_or(false, |m| !m.any()) { m.pop(); }
                m
            },
            styluses: {
                let s: Vec<f64> = v.get("styluses").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).filter(|x| x.is_finite())
                    .map(crate::wrap).take(STYLI).collect()).unwrap_or_default();
                if s.is_empty() { vec![STYLUS_A] } else { s }
            },
            mods: crate::deck_mod::DeckMods::from_json(v),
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
            if self.cue_mods.iter().any(|m| m.any()) { o.insert("cueMods".into(), json!(self.cue_mods.iter().map(|m| m.to_json()).collect::<Vec<_>>())); }
            if self.res != 0.0 { o.insert("res".into(), json!(self.res)); }
            if self.eq != [0.0; 3] { o.insert("eq".into(), json!(self.eq)); }
            if self.kill != [false; 3] { o.insert("kill".into(), json!(self.kill)); }
            if self.snap { o.insert("snap".into(), json!(true)); }
            if self.keylock { o.insert("keylock".into(), json!(true)); }
            if self.roll != 1.0 { o.insert("roll".into(), json!(self.roll)); }
            // always: a deck saved without them is from before styluses (its reader becomes one)
            o.insert("styluses".into(), json!(self.styluses));
            self.mods.write(o);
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
    /// Another stylus (none past STYLI), placed by STYLUS_PLACES: its index.
    pub fn add_stylus(&mut self) -> Option<usize> {
        if self.styluses.len() >= STYLI { return None }
        let Some(&first) = self.styluses.first() else { self.styluses.push(STYLUS_A); return Some(0) };
        let a = STYLUS_PLACES.iter().map(|u| crate::wrap(first + u * TAU))
            .find(|a| self.styluses.iter().all(|s| apart(*s, *a) > 0.3)).unwrap_or(crate::wrap(self.styluses[self.styluses.len() - 1] + 0.35));
        self.styluses.push(a);
        Some(self.styluses.len() - 1)
    }
    /// Stylus k taken off, unless it is the last one.
    pub fn remove_stylus(&mut self, k: usize) -> bool {
        if self.styluses.len() <= 1 || k >= self.styluses.len() { return false }
        self.styluses.remove(k);
        true
    }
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

/// How far apart two angles are round the circle (0 .. PI).
pub fn apart(a: f64, b: f64) -> f64 { let d = crate::wrap(a - b); d.min(TAU - d) }

/// Where a reader meets the circle of radius r about (cx, cy): its world angle.
pub(crate) fn crossing(cx: f64, cy: f64, r: f64, rd: &Reader) -> Option<f64> {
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

/// Where an old save's reader on a deck had its stylus: where it crossed the groove, else the angle of its middle.
pub(crate) fn reader_stylus(c: &Cog, rd: &Reader) -> f64 {
    crossing(c.x, c.y, c.radius() * GROOVE, rd).unwrap_or_else(|| ((rd.y1 + rd.y2) / 2.0 - c.y).atan2((rd.x1 + rd.x2) / 2.0 - c.x))
}

/// Migrate a save from before styluses (`cogs` and `readers` as loaded, readers seated): each deck saved without
/// styluses takes the readers seated on it as its styluses, at their crossing angles (the first one's level folded into
/// the deck's, so it sounds as loud; one at level 0 was a silent needle, and goes with no stylus), and those readers
/// go. The ids of the readers gone.
pub(crate) fn migrate_styluses(cogs: &mut [Cog], readers: &mut Vec<Reader>) -> Vec<u32> {
    let mut gone = Vec::new();
    for c in cogs.iter_mut() {
        let Some(mut d) = c.deck() else { continue };
        let saved = c.track.as_ref().and_then(|t| t.extra.get("deck")).map_or(false, |v| v.get("styluses").is_some());
        // a deck from before: its readers' styluses (none there: the default one, as read)
        if !saved {
            let on: Vec<&Reader> = readers.iter().filter(|r| r.on == Some(c.id)).collect();
            if !on.is_empty() {
                let heard: Vec<&Reader> = on.iter().copied().filter(|r| r.voice.level > 0.0).collect();
                // none heard: the deck was silent, and stays so under its first reader's place
                let keep = if heard.is_empty() { vec![on[0]] } else { heard };
                // (readers lying together, as one needle: one stylus)
                d.styluses = Vec::new();
                for r in &keep {
                    let a = crate::wrap(reader_stylus(c, r));
                    if d.styluses.len() < STYLI && d.styluses.iter().all(|s| apart(*s, a) > 0.02) { d.styluses.push(a) }
                }
                d.level = (d.level * keep[0].voice.level).clamp(0.0, 1.5);
                gone.extend(on.iter().map(|r| r.id));
            }
            c.set_deck(&d);
        }
    }
    readers.retain(|r| !gone.contains(&r.id));
    // a reader on a deck in a new save (none should be) only comes off it
    for r in readers.iter_mut() {
        if r.on.map_or(false, |id| cogs.iter().any(|c| c.id == id && c.is_deck())) {
            r.on = None;
            r.seat = None;
        }
    }
    gone
}

impl World {
    /// The audio's stylus ids and where each stylus of deck c is (its angle round the disc).
    pub fn styluses(&self, c: usize) -> Vec<(u32, f64)> {
        let Some(cg) = self.cogs.get(c) else { return Vec::new() };
        let Some(d) = cg.deck() else { return Vec::new() };
        d.styluses.iter().enumerate().map(|(k, a)| (stylus_id(cg.id, k), *a)).collect()
    }
    /// Each stylus on each deck, with where its loop is now and how fast it runs.
    pub fn decks(&self, out: &mut impl FnMut(DeckMotion)) {
        for (ci, c) in self.cogs.iter().enumerate() {
            let Some(d) = c.deck() else { continue };
            let (dir, n) = (d.dir(), d.roll_n());
            let (t0, th, rate) = if self.clock.paused || c.w == 0.0 { (self.clock.sim_t, self.render_th(ci), 0.0) } else { (self.clock.sim_t, c.th, dir * c.w / TAU) };
            let held = self.deck_held.contains(&c.id);
            for (k, phi) in d.styluses.iter().enumerate() {
                // a roll plays the slice n times a turn: the audio's loop is the slice (play.rs), its phase n times the disc's
                out(DeckMotion { stylus: stylus_id(c.id, k), t0, ph0: n * dir * (th - phi) / TAU, rate: n * rate, held });
            }
        }
    }
    /// Where each stylus on deck c is in its sample now, as drawn (seconds into the sample, in the loop), in order.
    pub fn deck_playheads(&self, c: usize) -> Vec<f64> {
        let Some(cg) = self.cogs.get(c) else { return Vec::new() };
        let Some(d) = cg.deck() else { return Vec::new() };
        let th = self.render_th(c);
        d.styluses.iter().map(|phi| {
            let ph = d.roll_n() * d.dir() * (th - phi) / TAU;
            d.start + (ph - ph.floor()) * d.len / d.roll_n()
        }).collect()
    }
    /// The first stylus's place on deck c in turns of the disc (as drawn, unwrapped as the angle is: 0 .. 1 is one
    /// pass of the whole loop).
    pub fn deck_phase(&self, c: usize) -> Option<f64> {
        let cg = self.cogs.get(c)?;
        let d = cg.deck()?;
        let phi = *d.styluses.first()?;
        Some(d.dir() * (self.render_th(c) - phi) / TAU)
    }
    /// Cue k of deck c: its loop now, played from its start at once (the record turned so the first stylus is at the
    /// loop's seam, as heard: the audio jumps there with a short crossfade).
    pub fn deck_cue(&mut self, c: usize, k: usize) -> bool {
        let Some(mut d) = self.cogs.get(c).and_then(|cg| cg.deck()) else { return false };
        let Some(&Some((start, len))) = d.cues.get(k) else { return false };
        d.start = start; d.len = len;
        self.cogs[c].set_deck(&d);
        let w = self.cogs[c].w;
        let Some(&phi) = d.styluses.first() else { return true };
        let lead = self.clock.sim_t - self.clock.view;
        let lead = if lead.is_finite() { lead } else { 0.0 };
        self.set_phase(c, crate::wrap(phi - w * lead));
        true
    }
    /// A finger has deck c at angle `a` (radians, as drawn, unwrapped along its travel), or lets go of it there: each
    /// stylus on it hears that place a touch delay from now.
    pub fn deck_touch(&mut self, c: usize, a: f64, release: bool) {
        let Some(cg) = self.cogs.get(c) else { return };
        let Some(d) = cg.deck() else { return };
        let (id, dir, n, w) = (cg.id, d.dir(), d.roll_n(), cg.w);
        let ahead = if self.clock.ahead.is_finite() { self.clock.ahead.max(0.0) } else { 0.0 };
        if release {
            // the audio reaches the finger's last place TOUCH_AHEAD past the rendering frame (`sim_t - ahead`), and
            // runs on from there as thrown: set the disc's phase at `sim_t` so its program meets `a` at that frame.
            let lead = self.clock.sim_t - self.clock.view;
            let lead = if lead.is_finite() { lead } else { 0.0 };
            self.set_phase(c, crate::wrap(a - w * (TOUCH_AHEAD - ahead + lead)));
        }
        let t = self.clock.sim_t - ahead + TOUCH_AHEAD;
        for (k, phi) in d.styluses.iter().enumerate() {
            if self.touches.len() >= TOUCH_QUEUE { self.touches.remove(0); }
            self.touches.push(DeckTouch { stylus: stylus_id(id, k), t, ph: n * dir * (a - phi) / TAU, release });
        }
        if release { self.deck_held.retain(|&x| x != id) } else if !self.deck_held.contains(&id) { self.deck_held.push(id) }
    }
}

#[cfg(test)]
mod cue_mods_tests {
    use super::*;
    #[test]
    fn a_cue_plays_with_its_own_settings_and_keeps_them() {
        let mut d = Deck { semi: 3.0, ..Deck::default() };
        d.set_cue(1, Some((1.0, 0.5)));
        d.set_cue_mods(1, CueMods { semi: Some(2.0), filter: Some(-0.5), ..Default::default() });
        // not its loop: the deck's
        assert_eq!((d.heard_pitch(), d.heard_filter()), (3.0, 0.0));
        d.start = 1.0; d.len = 0.5;
        assert_eq!(d.active_cue(), Some(1));
        assert_eq!((d.heard_pitch(), d.heard_filter(), d.heard_level()), (5.0, -0.5, d.level));
        let back = Deck::from_json(&d.to_json());
        assert_eq!(back.cue_mods(1), d.cue_mods(1));
        assert!(Deck::default().to_json().get("cueMods").is_none());
        // a new loop on the pad drops its settings
        d.set_cue(1, Some((2.0, 0.5)));
        assert!(!d.cue_mods(1).any());
    }

    #[test]
    fn deck_touch_does_not_double_count_lookahead() {
        let mut w = World::demo();
        let ci = 0;
        w.cogs[ci].track = Some(deck_track());
        w.solve();
        let omega = w.cogs[ci].w;
        assert!(omega.abs() > 0.0);
        let sr = 48_000.0;
        let f0 = 4800.0;
        let look_s = 0.024;
        let h = f0 + look_s * sr;
        w.clock.sim_t = 1.0;
        w.clock.view = 1.0 - look_s - 0.010;
        w.clock.ahead = look_s;

        // Touch point lands at f0 + TOUCH_AHEAD * sr, NOT h + TOUCH_AHEAD * sr
        let a = 1.234;
        w.deck_touch(ci, a, false);
        let pt = w.touches.pop().unwrap();
        let f_touch = h + (pt.t - w.clock.sim_t) * sr;
        assert!((f_touch - (f0 + TOUCH_AHEAD * sr)).abs() < 1e-6, "got {f_touch}, want {}", f0 + TOUCH_AHEAD * sr);

        // Release sets phase so DeckProg evaluated at f_touch meets `a` seamlessly
        w.deck_touch(ci, a, true);
        let pt_rel = w.touches.pop().unwrap();
        let f_rel = h + (pt_rel.t - w.clock.sim_t) * sr;
        let prog_at_rel = crate::wrap(w.cogs[ci].th + omega * (f_rel - h) / sr);
        assert!(apart(prog_at_rel, a) < 1e-9, "release phase mismatch: {prog_at_rel} vs {a}");
    }
}
