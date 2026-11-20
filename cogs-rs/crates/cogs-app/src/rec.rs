//! Recording (midi.js rec*): what the keyboard plays lands on the plate as pins, where the reader was when you heard
//! yourself play it, so it comes back round in time. A take is one undo step. It adds to what is there, or, set to
//! replace, rewrites the plate in place: each pin the reader passes during the take goes, and what you play takes its
//! room. Record quantize is its own setting, apart from the roll's snap for placing pins, and off by default: notes
//! land as played.
//! The audio thread stamps each key with the sim time heard alongside it (`RecEv::at`); the UI applies it here.
use crate::stage::Sel;
use cogs_sim::{scale_ix, scale_note, Dot, World, SCALES};
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

pub use crate::play::RecEv;

const MIN_LEN: f64 = 1. / 16.;
const TOP_RANGE: f64 = 3.;
const OCT: (f64, f64) = (1., 7.);

fn wrap(a: f64) -> f64 { a.rem_euclid(TAU) }
fn tidy(x: f64) -> f64 { (x * 1e6).round() / 1e6 }
fn same_cell(ring: f64, a: f64, d: &Dot) -> bool { d.ring == ring && (wrap(d.a - a + PI) - PI).abs() < 1e-6 }

struct Open { ring: f64, a: f64, at: f64, skip: f64, g: f64 }

/// How a take writes: add to the pins (false) or replace them as the reader passes; and its quantize, an index into
/// the roll's SNAPS (0: off, as played).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RecOpts { pub replace: bool, pub quant: usize }

pub struct Rec {
    pub cog: u32,
    pub reader: u32,
    open: HashMap<u8, Open>,
    pub n: u32,
    moved: u32,
    pub grew: bool,
    opts: RecOpts,
    /// The pins this take wrote, which its own sweep keeps: (ring, angle).
    took: Vec<(f64, f64)>,
    /// Replace: the plate's turn under the reader at the last sweep, as heard.
    swept: Option<f64>,
    pub erased: u32,
    /// Pins went from the plate (a take's note over one, or replace): a selection by index no longer holds.
    pub reshaped: bool,
}

/// What record would write to: the selected plate and its reader, or the selected reader and its plate.
pub fn target(w: &World, sel: Option<Sel>) -> Option<(u32, Option<u32>)> {
    match sel? {
        Sel::Cog(c) | Sel::Dot { cog: c, .. } => { w.cog(c)?.track.as_ref()?; Some((c, w.readers.iter().find(|r| r.on == Some(c)).map(|r| r.id))) }
        Sel::Reader(i) => { let r = w.readers.iter().find(|r| r.id == i)?; let c = r.on?; w.cog(c)?.track.as_ref()?; Some((c, Some(i))) }
        _ => None,
    }
}

/// Where a reader meets the circle of radius R about (cx, cy): its world angle, and how far along the reader.
fn crossing(cx: f64, cy: f64, r: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> Option<(f64, f64)> {
    let (dx, dy, fx, fy) = (x2 - x1, y2 - y1, x1 - cx, y1 - cy);
    let a = dx * dx + dy * dy; let b = 2. * (fx * dx + fy * dy); let d = b * b - 4. * a * (fx * fx + fy * fy - r * r);
    if a == 0. || d < 0. { return None }
    for u in [(-b - d.sqrt()) / (2. * a), (-b + d.sqrt()) / (2. * a)] { if (0. ..=1.).contains(&u) { return Some((u, (fy + dy * u).atan2(fx + dx * u))) } }
    None
}

impl Rec {
    pub fn start(w: &mut World, sel: Option<Sel>, have_keyboard: bool, opts: RecOpts) -> Result<(Rec, String), String> {
        let (c, rd) = target(w, sel).ok_or("select a plate or its reader to record")?;
        let rd = rd.ok_or("put a reader on this plate to record")?;
        if w.clock.paused { w.set_paused(false); }
        let turning = w.cog(c).map_or(false, |c| c.w != 0.);
        let how = if opts.replace { "replacing" } else { "recording onto" };
        let msg = if !turning { format!("plate {c} is not turning: give it a motor to record") }
            else if have_keyboard { format!("{how} plate {c}") } else { format!("{how} plate {c}: connect a keyboard to play") };
        Ok((Rec { cog: c, reader: rd, open: HashMap::new(), n: 0, moved: 0, grew: false, opts, took: Vec::new(), swept: None, erased: 0, reshaped: false }, msg))
    }
    pub fn live(&self, w: &World) -> bool { w.cog(self.cog).map_or(false, |c| c.track.is_some()) && w.readers.iter().any(|r| r.id == self.reader) }

    /// A key down, heard at sim time `at`. Returns a message when nothing could be written.
    pub fn note_on(&mut self, w: &mut World, note: u8, vel: u8, at: f64, velcurve: f64) -> Option<String> {
        let note_f = note as f64;
        let paused = w.clock.paused;
        let sim_t = w.clock.sim_t;
        let (bpm, beats) = (w.s.bpm, w.s.beats);
        let rd = w.readers.iter().find(|r| r.id == self.reader)?.clone();
        let c = w.cog_mut(self.cog)?;
        if paused { return Some("paused: press play to record".into()) }
        if c.w == 0. { return Some(format!("plate {} is not turning: nothing recorded", c.id)) }
        // the plate makes room for the note: an empty one moves to its octave, then its range grows
        if rd.tines == 0. {
            let t = c.track.as_mut()?;
            let (n0, b0, l) = (t.rings(), t.base(), SCALES[t.scale].1.len() as f64);
            let top = |t: &cogs_sim::Track| t.ring_note(t.rings() as i64 - 1);
            if t.dots.is_empty() && (note_f < t.base() || note_f > top(t)) { t.octave = (((note_f - t.root) / 12.).floor() - 1.).clamp(OCT.0, OCT.1) }
            while note_f < t.base() && t.range < TOP_RANGE && t.octave > OCT.0 { t.octave -= 1.; t.range += 1.; for d in &mut t.dots { d.ring += l } }
            while note_f > top(t) && t.range < TOP_RANGE { t.range += 1. }
            if t.rings() != n0 || t.base() != b0 { self.grew = true }
        }
        // the rings this reader can play, each with the note it sounds there (a comb's from where it is crossed)
        let t = c.track.as_ref()?;
        let comb = scale_ix(&rd.comb_scale).unwrap_or(0);
        let rings: Vec<(f64, f64, f64)> = (0..t.rings()).filter_map(|ring| {
            let (u, phi) = crossing(c.x, c.y, c.ring_r(ring as f64), rd.x1, rd.y1, rd.x2, rd.y2)?;
            let n = if rd.tines > 0. { scale_note(rd.comb_base, comb, ((u * rd.tines).floor()).min(rd.tines - 1.) as i64) } else { t.ring_note(ring as i64) };
            Some((ring as f64, phi, n))
        }).collect();
        if rings.is_empty() { return Some("the reader does not reach this plate's rings".into()) }
        // the nearest ring to the note, folded by octaves into what the reader reaches
        let lo = rings.iter().map(|r| r.2).fold(f64::INFINITY, f64::min);
        let hi = rings.iter().map(|r| r.2).fold(f64::NEG_INFINITY, f64::max);
        let mut n = note_f;
        while n < lo { n += 12. }
        while n > hi && n - 12. >= lo { n -= 12. }
        let hit = rings.iter().copied().reduce(|a, b| if (b.2 - n).abs() < (a.2 - n).abs() { b } else { a })?;
        let mut a = wrap(hit.1 - (c.th - c.w * (sim_t - at)));
        // quantize to the nearest step of the record snap; snapped ahead of the reader, the pin would sound again in a
        // moment, so it skips until the reader is past (you have just played it)
        let g = crate::stage::roll::snap_steps(bpm, beats, c, self.opts.quant);
        let mut skip = f64::NEG_INFINITY;
        if g > 0. {
            let t = c.track.as_ref()?;
            let dir = if c.w < 0. { -1. } else { 1. };
            let u = wrap(-dir * a) / TAU * t.div;
            let q = wrap(-dir * ((u / g).round() * g) * TAU / t.div);
            let lead = -(wrap(q - a + PI) - PI) / c.w;
            if lead > 0. { skip = at + lead + 0.02 }
            a = q;
        }
        let vs = rd.voice.vel_sense;
        let vx = vel as f64 / 127.;
        let v = (1. - vs + vs * vx.powf(velcurve)).clamp(0.02, 1.);
        let t = c.track.as_mut()?;
        let n0 = t.dots.len();
        t.dots.retain(|d| !same_cell(hit.0, a, d));
        self.reshaped |= t.dots.len() != n0;
        t.dots.push(Dot { ring: hit.0, a, p: 1., v, len: 1., skip: f64::INFINITY, flash: at });
        self.open.insert(note, Open { ring: hit.0, a, at, skip, g });
        self.took.push((hit.0, a));
        self.n += 1;
        if hit.2 != note_f { self.moved += 1 }
        None
    }
    /// A key up, heard at `at`: its pin takes the length it was held.
    pub fn note_off(&mut self, w: &mut World, note: u8, at: f64) {
        let Some(h) = self.open.remove(&note) else { return };
        Self::close(w, self.cog, &h, at);
    }
    fn close(w: &mut World, cog: u32, h: &Open, at: f64) {
        let Some(c) = w.cog_mut(cog) else { return };
        let cw = c.w.abs();
        let Some(t) = c.track.as_mut() else { return };
        let steps = (at - h.at) * cw * t.div / TAU;
        let len = if h.g > 0. { h.g.max((steps / h.g).round() * h.g) } else { tidy(steps) }.clamp(MIN_LEN, t.div);
        if let Some(d) = t.dots.iter_mut().find(|d| same_cell(h.ring, h.a, d)) { d.len = tidy(len); d.skip = h.skip; }
    }
    /// Replace: the pins the reader passed since the last sweep go, all but the take's own. `heard` is the sim time
    /// being heard, as the keys are stamped. Called each frame; true when it took pins away.
    pub fn sweep(&mut self, w: &mut World, heard: f64) -> bool {
        if !self.opts.replace || w.clock.paused { self.swept = None; return false }
        let sim_t = w.clock.sim_t;
        let Some(rd) = w.readers.iter().find(|r| r.id == self.reader).cloned() else { return false };
        let Some(c) = w.cog_mut(self.cog) else { return false };
        let th = c.th - c.w * (sim_t - heard);
        let Some(th0) = self.swept.replace(th) else { return false };
        let turn = th - th0;
        if turn == 0. || c.w == 0. { return false }
        let span = turn.abs().min(TAU);
        let (cx, cy) = (c.x, c.y);
        let radii: Vec<(f64, f64)> = { let Some(t) = c.track.as_ref() else { return false }; (0..t.rings()).map(|r| (r as f64, c.ring_r(r as f64))).collect() };
        let under: Vec<(f64, f64)> = radii.iter().filter_map(|&(ring, r)| crossing(cx, cy, r, rd.x1, rd.y1, rd.x2, rd.y2).map(|(_, phi)| (ring, wrap(phi - th)))).collect();
        let Some(t) = c.track.as_mut() else { return false };
        let took = &self.took;
        let n0 = t.dots.len();
        t.dots.retain(|d| {
            if took.iter().any(|&(ring, a)| same_cell(ring, a, d)) { return true }
            let Some(&(_, now)) = under.iter().find(|u| u.0 == d.ring) else { return true };
            // the arc the reader crossed: back from where it is now, against the turn
            let off = if turn > 0. { wrap(d.a - now) } else { wrap(now - d.a) };
            !(off <= span && span > 0.)
        });
        let gone = (n0 - t.dots.len()) as u32;
        self.erased += gone;
        self.reshaped |= gone > 0;
        gone > 0
    }
    /// End the take: held keys close now. Returns what to say.
    pub fn stop(mut self, w: &mut World, at: f64) -> String {
        if !self.live(w) { return "recording stopped: its plate is gone".into() }
        for (_, h) in self.open.drain() { Self::close(w, self.cog, &h, at) }
        let s = if self.n == 1 { "" } else { "s" };
        let moved = if self.moved > 0 { format!(" ({} moved to fit its scale or reach)", self.moved) } else { String::new() };
        let erased = if self.erased > 0 { format!(", {} replaced", self.erased) } else { String::new() };
        format!("{} note{s} on plate {}{moved}{erased}", self.n, self.cog)
    }
}
