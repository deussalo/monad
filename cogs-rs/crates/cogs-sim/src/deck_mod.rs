//! A deck's knobs as macro destinations, the way the wave synth's knobs are: a deck has eight macros (M1–M8, as a
//! synth does), each with a resting value, and routes from a macro to a knob with a depth (-1 .. 1 of the knob's whole
//! sweep). A cam, probe or LFO linked to the deck turns a macro (`MacroLink` to `Part::Deck`, the same motion programs
//! a synth's macros take), and the audio side moves the knobs from there, smoothly (cogs-dsp deck.rs `DeckMod`).
//!
//! Saved inside the deck's own JSON, beside its other keys, only when set: `mac` (the macros' resting values) and
//! `mods` (`[{"src":"m1","dst":"filter","amt":0.5}, ...]`). A deck without them saves as before.

use crate::deck::{Deck, EQ_MAX, EQ_MIN};
use serde_json::{json, Map, Value};

/// How many macros a deck has (as a synth).
pub const DECK_MACROS: usize = 8;
/// The knobs a macro can move, by name as saved.
pub const DECK_KNOBS: [&str; 7] = ["level", "pitch", "filter", "res", "low", "mid", "high"];
pub const K_LEVEL: usize = 0;
pub const K_PITCH: usize = 1;
pub const K_FILTER: usize = 2;
pub const K_RES: usize = 3;
pub const K_LOW: usize = 4;
/// The pitch knob's sweep either way, in semitones (the deck sheet's knob).
pub const PITCH_SPAN: f64 = 36.0;

/// One route: macro `src` (0-based) moves knob `dst` (DECK_KNOBS) by `amt` of its sweep at the macro's full turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckRoute { pub src: u8, pub dst: u8, pub amt: f64 }

/// A deck's macros and their routes.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeckMods { pub mac: [f64; DECK_MACROS], pub routes: Vec<DeckRoute> }

impl DeckMods {
    pub fn from_json(v: &Value) -> DeckMods {
        let mut m = DeckMods::default();
        if let Some(a) = v.get("mac").and_then(|x| x.as_array()) {
            for (i, x) in a.iter().take(DECK_MACROS).enumerate() { m.mac[i] = x.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0) }
        }
        for r in v.get("mods").and_then(|x| x.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
            let src = r.get("src").and_then(|s| s.as_str()).and_then(|s| s.strip_prefix('m')).and_then(|s| s.parse::<usize>().ok()).filter(|s| (1..=DECK_MACROS).contains(s));
            let dst = r.get("dst").and_then(|s| s.as_str()).and_then(|s| DECK_KNOBS.iter().position(|k| *k == s));
            let amt = r.get("amt").and_then(|x| x.as_f64()).filter(|x| x.is_finite()).unwrap_or(0.0).clamp(-1.0, 1.0);
            if let (Some(s), Some(d)) = (src, dst) { if amt != 0.0 { m.set((s - 1) as u8, d as u8, amt) } }
        }
        m
    }
    /// Its keys into a deck's JSON, only those not at rest.
    pub fn write(&self, o: &mut Map<String, Value>) {
        if self.mac.iter().any(|x| *x != 0.0) { o.insert("mac".into(), json!(self.mac)); }
        if !self.routes.is_empty() {
            o.insert("mods".into(), json!(self.routes.iter().map(|r| json!({"src": format!("m{}", r.src + 1), "dst": DECK_KNOBS[r.dst as usize], "amt": r.amt})).collect::<Vec<_>>()));
        }
    }
    /// How far macro src moves knob dst (0: no route).
    pub fn amt(&self, src: u8, dst: u8) -> f64 { self.routes.iter().find(|r| r.src == src && r.dst == dst).map_or(0.0, |r| r.amt) }
    /// Set (0: take away) the route from macro src to knob dst.
    pub fn set(&mut self, src: u8, dst: u8, amt: f64) {
        if src as usize >= DECK_MACROS || dst as usize >= DECK_KNOBS.len() { return }
        let amt = if amt.is_finite() { amt.clamp(-1.0, 1.0) } else { 0.0 };
        match self.routes.iter().position(|r| r.src == src && r.dst == dst) {
            Some(i) if amt == 0.0 => { self.routes.remove(i); }
            Some(i) => self.routes[i].amt = amt,
            None if amt != 0.0 => self.routes.push(DeckRoute { src, dst, amt }),
            None => {}
        }
    }
    /// Whether macro m moves anything.
    pub fn routed(&self, m: u8) -> bool { self.routes.iter().any(|r| r.src == m) }
    /// Every knob's depth from each macro: amt[macro][knob].
    pub fn matrix(&self) -> [[f64; DECK_KNOBS.len()]; DECK_MACROS] {
        let mut a = [[0.0; DECK_KNOBS.len()]; DECK_MACROS];
        for r in &self.routes { a[r.src as usize][r.dst as usize] = r.amt }
        a
    }
}

/// A knob's sweep, in its own units: level 0 .. 1.5, pitch in semitones, the filter -1 .. 1, resonance 0 .. 1, each
/// isolator band in dB.
pub fn knob_range(k: usize) -> (f64, f64) {
    match k {
        K_LEVEL => (0.0, 1.5),
        K_PITCH => (-PITCH_SPAN, PITCH_SPAN),
        K_FILTER => (-1.0, 1.0),
        K_RES => (0.0, 1.0),
        _ => (EQ_MIN, EQ_MAX),
    }
}
/// Where a deck has knob k, in its units.
pub fn knob_value(d: &Deck, k: usize) -> f64 {
    match k {
        // as heard: the playing cue's own settings over the deck's
        K_LEVEL => d.heard_level(),
        K_PITCH => d.heard_pitch(),
        K_FILTER => d.heard_filter(),
        K_RES => d.heard_res(),
        _ => d.eq[(k - K_LOW).min(2)],
    }
}
/// A value as a place on the knob's sweep (0 .. 1).
pub fn knob_norm(k: usize, x: f64) -> f64 { let (a, b) = knob_range(k); ((x - a) / (b - a)).clamp(0.0, 1.0) }
pub fn knob_denorm(k: usize, n: f64) -> f64 { let (a, b) = knob_range(k); a + (b - a) * n.clamp(0.0, 1.0) }
/// Where knob k is moved to (in its units) with the macros at `mac`: its own place plus each route's macro times depth,
/// along the knob's sweep, kept on it.
pub fn knob_moved(d: &Deck, k: usize, mac: &[f64; DECK_MACROS]) -> f64 {
    let mut n = knob_norm(k, knob_value(d, k));
    for r in d.mods.routes.iter().filter(|r| r.dst as usize == k) { n += mac[r.src as usize].clamp(0.0, 1.0) * r.amt }
    knob_denorm(k, n)
}

impl crate::world::World {
    /// Where deck cog `id`'s macros are at sim time t: each turned by a cam, probe or LFO linked to it, else at rest.
    pub fn deck_macros(&self, id: u32, t: f64) -> [f64; DECK_MACROS] {
        let mut m = self.cog(id).and_then(|c| c.deck()).map_or([0.0; DECK_MACROS], |d| d.mods.mac);
        let mut got = [false; DECK_MACROS];
        self.motions(&mut |mo| {
            if mo.target == crate::model::Part::Deck(id) && !got[mo.slot as usize] { got[mo.slot as usize] = true; m[mo.slot as usize] = mo.value_at(t).clamp(0.0, 1.0) }
        });
        m
    }
    /// Which of deck cog `id`'s macros something turns.
    pub fn deck_driven(&self, id: u32) -> [bool; DECK_MACROS] {
        let mut got = [false; DECK_MACROS];
        self.motions(&mut |mo| if mo.target == crate::model::Part::Deck(id) { got[mo.slot as usize] = true });
        got
    }
}
