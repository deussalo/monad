//! The turntable: a reader on a spinning disc plays a loop cut from a sample, and the disc's angle under the reader is
//! the playhead. One turn of the disc is one pass of the loop, so the disc's motion is the playback: a steady spin
//! plays it, a slower motor drops pitch and tempo together, a reversed one plays it backwards, a hand on the disc
//! scrubs it. Stopped, a vinyl deck goes quiet (the stylus is not moving); a hold deck loops a short slice where it
//! stopped, as a CDJ's stutter does.
//!
//! The sim sends the disc's motion as a closed form (`DeckProg`: the loop phase at a frame and turns per second),
//! again whenever it changes. Between sends the phase runs on by itself, so playback is exact to the frame; a new send
//! is followed within a few ms rather than jumped to, so a finger's scrub is smooth.
//!
//! A deck can be re-pitched (`DeckSet::pitch`, semitones) without leaving the disc's time: two overlapping grains,
//! each anchored where the stylus was when it began, read on from there at the pitch's ratio times the stylus's own
//! motion, so a scrub or a slower motor still bends it, and the loop stays locked to the disc.

use crate::wave::{motion_at, Aux, Motion, MotionProg};
use crate::{fmadd, Sends, BLOCK, FIELD_SLOTS};

/// Exact cos(2*pi*g) for g in [0, 1], 13th-order polynomial (<7e-10 error, zero LUT, zero libm).
#[inline(always)]
fn fast_cos_turns(g: f64) -> f64 {
    let q = if g > 0.5 { 1.0 - g } else { g };
    let u = 0.25 - q;
    let x = std::f64::consts::TAU * u;
    let x2 = x * x;
    let p = fmadd(1.0 / 6_227_020_800.0_f64, x2, -1.0 / 39_916_800.0);
    let p = fmadd(p, x2, 1.0 / 362_880.0);
    let p = fmadd(p, x2, -1.0 / 5_040.0);
    let p = fmadd(p, x2, 1.0 / 120.0);
    let p = fmadd(p, x2, -1.0 / 6.0);
    x * fmadd(p, x2, 1.0)
}
use crate::keylock::Keylock;
use std::sync::Arc;

/// A sample in memory, de-interleaved, at its own rate.
#[derive(Debug)]
pub struct Sample { pub l: Vec<f32>, pub r: Vec<f32>, pub sr: f64 }
impl Sample {
    pub fn secs(&self) -> f64 { self.l.len() as f64 / self.sr }
}

/// A deck's settings: which sample, the loop (seconds into it), how it stops, and its level and pan.
#[derive(Clone, Debug)]
pub struct DeckSet { pub sample: Arc<Sample>, pub start: f64, pub len: f64, pub hold: bool, pub level: f32, pub pan: f32, pub pitch: f32,
    /// the loop at half, a quarter and an eighth of the sample's rate (`Mips::build`, off the audio thread): read
    /// played fast, so what would fold back above the output's Nyquist is not there to fold
    pub mips: Option<Arc<Mips>>,
    /// the DJ filter (-1 low-pass .. 0 off .. 1 high-pass) and its resonance (0 .. 1)
    pub filter: f32, pub res: f32,
    /// the isolator's band gains, linear: under 250 Hz, between, over 2.5 kHz (0 kills the band)
    pub eq: [f32; 3],
    /// keylock: the sound keeps its pitch (the sample's own, or `pitch`) whatever the disc's speed; and the sample's
    /// attacks (`onset::detect`, off the audio thread), which keylock keeps crisp
    pub keylock: bool, pub onsets: Option<Arc<Vec<crate::onset::Onset>>>,
    /// the macros' routes to the knobs (cogs-sim deck_mod.rs): with none, the knobs are as set above
    pub md: DeckMod }

/// The knobs a deck's macros move, in order: level, pitch (semitones), filter, resonance, the isolator's low, mid and
/// high (dB).
pub const DECK_KNOBS: usize = 7;
pub const DECK_MACROS: usize = 8;
/// A deck's macros and routes, as the audio thread needs them: each knob's own place on its sweep (0 .. 1) and the
/// sweep's ends in its units, the macros' resting values (a macro turned by a cam, probe or LFO takes its motion's
/// value instead, `Cmd::DeckMotion`), and how far each macro moves each knob (of its sweep, at the macro's full turn).
/// A killed band stays killed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeckMod { pub on: bool, pub base: [f32; DECK_KNOBS], pub lo: [f32; DECK_KNOBS], pub hi: [f32; DECK_KNOBS], pub mac: [f32; DECK_MACROS], pub amt: [[f32; DECK_KNOBS]; DECK_MACROS] }
impl DeckMod {
    /// Knob k (in its units) with the macros at `mac`; `own` is the knob as set, used when nothing is routed.
    #[inline]
    fn has_mod(&self, k: usize) -> bool { self.on && self.amt.iter().any(|r| r[k] != 0.) }
    #[inline]
    fn knob(&self, k: usize, mac: &[f64; DECK_MACROS], own: f64) -> f64 {
        if !self.has_mod(k) { return own }
        let mut n = self.base[k] as f64;
        for (j, m) in mac.iter().enumerate() { n += m.clamp(0., 1.) * self.amt[j][k] as f64 }
        let (a, b) = (self.lo[k] as f64, self.hi[k] as f64);
        a + (b - a) * n.clamp(0., 1.)
    }
}
impl DeckSet {
    /// A deck playing `sample`'s loop from `start`, `len` long, nothing else set.
    pub fn plain(sample: Arc<Sample>, start: f64, len: f64) -> DeckSet {
        DeckSet { sample, start, len, hold: false, level: 1.0, pan: 0.0, pitch: 0.0, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: DeckMod::default() }
    }
}

/// A stretch of a sample, low-passed and halved in rate, again and again: level i is at the sample's rate / 2^(i+1).
#[derive(Debug)]
pub struct Mips { pub from: f64, pub to: f64, levels: Vec<[Vec<f32>; 2]> }
impl Mips {
    /// The levels for the sample from `from` to `to` seconds (a loop and a little either side).
    pub fn build(s: &Sample, from: f64, to: f64) -> Mips {
        let n = s.l.len() as i64;
        let (a, b) = (((from * s.sr).floor() as i64).clamp(0, n), ((to * s.sr).ceil() as i64).clamp(0, n));
        let from = a as f64 / s.sr;
        // a windowed sinc at a quarter of the rate (the half-rate's Nyquist, less a little for the transition)
        const TAPS: i64 = 31;
        let h: Vec<f64> = (0..TAPS).map(|k| {
            let x = (k - TAPS / 2) as f64;
            let fc = 0.22;
            let sinc = if x == 0. { 2. * fc } else { (std::f64::consts::TAU * fc * x).sin() / (std::f64::consts::PI * x) };
            let w = 0.42 - 0.5 * (std::f64::consts::TAU * k as f64 / (TAPS - 1) as f64).cos() + 0.08 * (2. * std::f64::consts::TAU * k as f64 / (TAPS - 1) as f64).cos();
            sinc * w
        }).collect();
        let sum: f64 = h.iter().sum();
        let down = |x: &[f32]| -> Vec<f32> {
            let m = x.len() as i64;
            (0..(m + 1) / 2).map(|i| {
                let c = 2 * i;
                let mut acc = 0.;
                for k in 0..TAPS { let j = c + k - TAPS / 2; if j >= 0 && j < m { acc += h[k as usize] * x[j as usize] as f64 } }
                (acc / sum) as f32
            }).collect()
        };
        let mut levels: Vec<[Vec<f32>; 2]> = Vec::with_capacity(3);
        let mut cur = [s.l[a as usize..b as usize].to_vec(), s.r[a as usize..b as usize].to_vec()];
        for _ in 0..3 {
            let nx = [down(&cur[0]), down(&cur[1])];
            levels.push([nx[0].clone(), nx[1].clone()]);
            cur = nx;
        }
        Mips { from, to: b as f64 / s.sr, levels }
    }
}

/// The disc's motion under the reader: the loop phase (turns; its fraction is where in the loop) at frame `f0`, and
/// turns per second from there (negative: backwards).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckProg { pub f0: f64, pub ph0: f64, pub rate: f64 }

/// The slice a stopped hold deck loops, as a part of the loop, and how slow counts as stopped (as a playback ratio:
/// seconds of the sample per second, so the same for every loop length).
const HOLD_PART: f64 = 1. / 16.;
const STOPPED: f64 = 0.04;
/// The level follows the stylus's speed, as a cartridge's output follows the groove's velocity: (|r| / full)^LEVEL_POW,
/// where full is the train's own ratio (at most 1, at least a quarter), so a deck at its motor's speed is at full level.
const LEVEL_POW: f64 = 0.7;
/// A hand on the disc: where the finger has the record (`DeckTouch`), a ring of points ahead of the audio, played as
/// one smooth curve through them. Past the last point the record coasts to a stop in about this long, and holds.
const TOUCHES: usize = 16;
const COAST: f64 = 0.005;
/// The shortest curve to a point, in seconds: a point that comes late is reached this quickly, never jumped to.
const SEG_MIN: f64 = 0.003;
/// After a hand lets go, the program is followed this gently (seconds) for SOFT, so the record catches up without a jump.
const SOFT: f64 = 0.25;
const SOFT_TAU: f64 = 0.04;
/// The pitch shifter's crossfade in and out (seconds): off while a hand is on the disc or far off the train's speed.
const SHIFT_XF: f64 = 0.015;

struct Deck {
    part: u32,
    set: Option<DeckSet>,
    prog: Option<DeckProg>,
    /// the phase being played (follows the program's), last sample's, and whether it has started
    ph: f64, last: f64, started: bool,
    /// the vinyl gate (0 stopped .. 1 at speed), the hold mix and where the held slice starts and has got to
    gate: f64, held: f64, hold_at: f64, hold_t: f64,
    /// a DC blocker per channel, so a stylus at rest is silent
    dc: [f64; 2], dcx: [f64; 2],
    /// a jump (a cue, a new loop): the old place plays on, fading out over `JUMP` while the new one fades in
    was: f64, was_v: f64, fade: f64,
    /// the pitch shifter's two grains: how far through each is (0..1), and where (loop turns, unwrapped) each began
    g: [f64; 2], anchor: [f64; 2],
    /// each grain's offset (loop turns) from its anchor, chosen as it begins so it lines up with the other grain
    off: [f64; 2],
    /// a hand on the disc: its points ahead (frame, phase, let go here), the curve being played to the next one (from
    /// frame, frames long, its cubic's coefficients), the last point reached, the whole-turn offset that puts the
    /// finger's phase on the deck's, and the stylus's speed (turns per frame)
    touch: [(f64, f64, bool); TOUCHES], t_head: usize, t_len: usize, touching: bool,
    seg: Option<Seg>, prev_pt: Option<(f64, f64)>, t_off: f64, vt: f64,
    /// whether a program came since the hand went down, and how long the program is still followed gently
    prog_new: bool, soft: f64,
    /// the level (follows the stylus's speed), and the pitch shifter's share (0 bypassed .. 1)
    lvl: f64, shift_mix: f64,
    /// a low-pass that tracks the speed below the sample's own (the interpolator's images lie above what the slowed
    /// sample holds): its state per channel, and its coefficients, made anew every LP_EVERY frames
    lp: [[f64; 2]; 4], lp_a: [[f64; 3]; 2], lp_n: u32, lp_fc: f64,
    last_q: f64, last_gt: f64, flt_cf: SvfC, flt_cf_x: f64, flt_cf_res: f64,
    /// where its sound goes besides the dry mix (the fields the reader stands in), and what it was last block, so a
    /// change glides across one block rather than clicking
    sends: Sends, sends_was: Sends,
    /// the isolator's two splits and the DJ filter, each a state-variable filter per channel; the filter's knob as
    /// it glides
    eq_f: [[Svf; 6]; 2], eq_mix: f64, flt: [Svf; 2], flt_x: f64,
    /// keylock's stretcher (from the pool, while the deck lives) and its share (0 plain .. 1)
    kl: Option<Box<Keylock>>, kl_mix: f64,
    /// the macros' motions (a cam, probe or LFO turning one), as the wave synth's: followed with a short glide
    mo: [Option<Motion>; DECK_MACROS],
    /// the knobs as heard, each following where the macros put it (NaN: not yet heard): the level and resonance
    /// glide sample by sample, the pitch and the isolator's gains ramp across a block
    gain: f64, pitch_s: f64, res_x: f64, eq_g: [f64; 3],
}

/// A state-variable filter (trapezoidal, so it can be swept freely): its two integrators.
#[derive(Clone, Copy, Default)]
struct Svf { ic1: f64, ic2: f64 }
/// Its coefficients for a cutoff and damping (k = 1/Q).
#[derive(Clone, Copy)]
struct SvfC { a1: f64, a2: f64, a3: f64, k: f64 }
impl SvfC {
    fn new(fc: f64, fs: f64, k: f64) -> SvfC {
        let g = (std::f64::consts::PI * (fc / fs).min(0.49)).tan();
        let a1 = 1. / (1. + g * (g + k));
        SvfC { a1, a2: g * a1, a3: g * g * a1, k }
    }
}
impl Svf {
    /// One sample: (low-pass, high-pass).
    #[inline]
    fn run(&mut self, c: &SvfC, x: f64) -> (f64, f64) {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = 2. * v1 - self.ic1; self.ic2 = 2. * v2 - self.ic2;
        (v2, x - c.k * v1 - v2)
    }
}
const LP_EVERY: u32 = 16;
/// A curve to a touch point: from frame `fa`, `h` frames long, its cubic in u = 0..1, the point (frame, phase) and
/// whether the finger lifts there, and whether its slope there was guessed (the point after was not yet known).
#[derive(Clone, Copy)]
struct Seg { fa: f64, h: f64, c: [f64; 4], tf: f64, tp: f64, rel: bool, guess: bool }
/// A pitch shifter's grain, in seconds: long enough for a bass note's period, short enough to follow a scratch.
const GRAIN: f64 = 0.06;
const JUMP: f64 = 0.004;
/// How far off the program's phase must be, in seconds of the sample, to be a jump rather than a nudge to follow.
const JUMP_AT: f64 = 0.03;

pub struct Decks {
    fs: f64,
    decks: Vec<Deck>,
    follow: f64,
    k_soft: f64, dc_a: f64, gate_a: f64, lvl_a: f64, xf_a: f64, coast: f64, gain_a: f64, flt_a: f64,
    eq_lo: SvfC, eq_hi: SvfC,
    /// replaced deck settings (sample, mips, onsets), kept so their memory is not freed on the audio thread
    pub(crate) retired: Vec<DeckSet>,
    /// keylock stretchers, made with the engine, lent to decks as they come
    kl_pool: Vec<Box<Keylock>>,
    /// the frame the next block starts at (a motion's glide starts from where it is now)
    frame: u64,
}
/// How many decks can be keylocked at once (each stretcher holds about 120 KB).
const KEYLOCKS: usize = 12;

impl Decks {
    pub fn new(fs: f64, max: usize) -> Self {
        let kl_pool = (0..KEYLOCKS).map(|i| Box::new(Keylock::new(fs, i as f64 / KEYLOCKS as f64))).collect();
        Decks {
            fs, decks: Vec::with_capacity(max),
            follow: 1. - (-1. / (0.004 * fs)).exp(),
            k_soft: 1. - (-1. / (SOFT_TAU * fs)).exp(),
            dc_a: 1. - (-2. * std::f64::consts::PI * 12. / fs).exp(),
            gate_a: 1. - (-1. / (0.006 * fs)).exp(),
            lvl_a: 1. - (-1. / (0.001 * fs)).exp(),
            xf_a: 1. - (-1. / (SHIFT_XF * fs)).exp(),
            coast: (-1. / (COAST * fs)).exp(),
            gain_a: 1. - (-1. / (0.004 * fs)).exp(),
            flt_a: 1. - (-1. / (0.009 * fs)).exp(),
            eq_lo: SvfC::new(250., fs, std::f64::consts::SQRT_2),
            eq_hi: SvfC::new(2500., fs, std::f64::consts::SQRT_2),
            retired: Vec::with_capacity(32), kl_pool, frame: 0,
        }
    }
    /// A deck's playhead (loop turns, unwrapped), for tests.
    pub fn phase(&self, part: u32) -> Option<f64> { self.decks.iter().find(|d| d.part == part).map(|d| d.ph) }
    pub fn active(&self) -> usize { self.decks.iter().filter(|d| d.set.is_some()).count() }
    fn retire(&mut self, s: Option<DeckSet>) {
        if let Some(s) = s { if self.retired.len() < self.retired.capacity() { self.retired.push(s) } }
    }
    fn slot(&mut self, part: u32) -> Option<&mut Deck> {
        if let Some(i) = self.decks.iter().position(|d| d.part == part) { return self.decks.get_mut(i) }
        if self.decks.len() == self.decks.capacity() { return None }
        let kl = self.kl_pool.pop();
        self.decks.push(Deck { kl, kl_mix: 0., part, set: None, prog: None, ph: 0., last: 0., started: false, gate: 0., held: 0., hold_at: 0., hold_t: 0., dc: [0.; 2], dcx: [0.; 2], was: 0., was_v: 0., fade: 0., g: [0., 0.5], anchor: [0.; 2], off: [0.; 2],
            touch: [(0., 0., false); TOUCHES], t_head: 0, t_len: 0, touching: false, seg: None, prev_pt: None, t_off: 0., vt: 0., prog_new: false, soft: 0., lvl: 0., shift_mix: 0., lp: [[0.; 2]; 4], lp_a: [[1., 0., 0.]; 2], lp_n: 0, lp_fc: -1., last_q: -1., last_gt: 1., flt_cf: SvfC { a1: 1., a2: 0., a3: 0., k: 1. }, flt_cf_x: f64::NAN, flt_cf_res: f64::NAN, sends: Sends::default(), sends_was: Sends::default(), eq_f: [[Svf::default(); 6]; 2], eq_mix: 0., flt: [Svf::default(); 2], flt_x: 0., mo: [None; DECK_MACROS], gain: f64::NAN, pitch_s: f64::NAN, res_x: f64::NAN, eq_g: [f64::NAN; 3] });
        self.decks.last_mut()
    }
    pub fn set(&mut self, part: u32, set: Option<DeckSet>) {
        let old = match self.slot(part) { Some(d) => std::mem::replace(&mut d.set, set), None => set };
        self.retire(old);
    }
    /// A macro's motion (0-based slot), or None: back to its resting value.
    pub fn motion(&mut self, part: u32, slot: usize, prog: Option<MotionProg>) {
        if slot >= DECK_MACROS { return }
        let (fs, frame) = (self.fs, self.frame as f64);
        let Some(d) = self.slot(part) else { return };
        d.mo[slot] = prog.map(|p| {
            let g = 1. - (-(BLOCK as f64) / (if p.glide > 0. { p.glide } else { 0.003 } * fs)).exp();
            let y = d.mo[slot].map_or_else(|| motion_at(&p, frame, fs), |o| o.y);
            Motion { p, g, y }
        });
    }
    /// Where a deck's macros are now (its motions as followed, else at rest), for tests.
    pub fn macros(&self, part: u32) -> Option<[f64; DECK_MACROS]> {
        let d = self.decks.iter().find(|d| d.part == part)?;
        let set = d.set.as_ref()?;
        Some(std::array::from_fn(|k| d.mo[k].map_or(set.md.mac[k] as f64, |m| m.y)))
    }
    pub fn prog(&mut self, part: u32, prog: Option<DeckProg>) {
        if let Some(d) = self.slot(part) { d.prog = prog; d.prog_new = true }
    }
    /// Where a finger has the record: phase `ph` (loop turns, unwrapped along the finger's travel) at frame `f`; `release`
    /// on the last one, as the finger lifts. The program is not followed while a hand is on the disc.
    pub fn touch(&mut self, part: u32, f: f64, ph: f64, release: bool) {
        let Some(d) = self.slot(part) else { return };
        if !d.touching {
            // a hand comes down: from wherever the deck is, and as fast as it is going
            d.touching = true; d.t_len = 0; d.t_head = 0; d.seg = None; d.prev_pt = None; d.prog_new = false; d.soft = 0.;
            if !d.started { d.ph = ph; d.last = ph; d.started = true; d.anchor = [ph; 2]; d.off = [0.; 2] }
            d.vt = d.ph - d.last;
            d.t_off = (d.ph - ph).round();
        }
        let mut p = ph + d.t_off;
        // the finger's phase is unwrapped along its travel; should it ever wrap, keep it on the deck's turn
        let near = if d.t_len > 0 { d.touch[(d.t_head + d.t_len - 1) % TOUCHES].1 } else { d.prev_pt.map_or(d.ph, |q| q.1) };
        if (p - near).abs() > 0.5 { let k = (near - p).round(); d.t_off += k; p += k }
        if d.t_len == TOUCHES { d.t_head = (d.t_head + 1) % TOUCHES; d.t_len -= 1 }
        d.touch[(d.t_head + d.t_len) % TOUCHES] = (f, p, release);
        d.t_len += 1;
    }
    /// The fields a reader's sound is sent to, and the dry left.
    pub fn sends(&mut self, part: u32, sends: Sends) {
        if let Some(d) = self.slot(part) { d.sends = sends }
    }
    pub fn remove(&mut self, part: u32) {
        if let Some(i) = self.decks.iter().position(|d| d.part == part) {
            let mut d = self.decks.swap_remove(i);
            if let Some(k) = d.kl.take() { self.kl_pool.push(k) }
            self.retire(d.set)
        }
    }
    pub fn panic(&mut self) { for d in &mut self.decks { d.prog = None; d.gate = 0.; d.held = 0.; d.touching = false; d.t_len = 0; d.seg = None; d.lvl = 0. } }

    /// Add `n` frames from `frame` into the dry bus.
    pub(crate) fn process(&mut self, frame: u64, n: usize, out_l: &mut [f32], out_r: &mut [f32], aux: &mut Aux) {
        let n = n.min(BLOCK);
        let (fs, k) = (self.fs, self.follow);
        let (k_soft, dc_a, gate_a, lvl_a, xf_a, coast, gain_a, flt_a) =
            (self.k_soft, self.dc_a, self.gate_a, self.lvl_a, self.xf_a, self.coast, self.gain_a, self.flt_a);
        self.frame = frame + n as u64;
        for d in &mut self.decks {
            // take settings out for the block to split borrows without Arc refcount churn; always restored below
            let Some(set) = d.set.take() else { continue };
            'deck: { 
            // the macros: each motion followed (as the wave synth's are), else at rest; and the knobs they move
            let mut mac = set.md.mac.map(|x| x as f64);
            for k in 0..DECK_MACROS { if let Some(mo) = &mut d.mo[k] { let x = motion_at(&mo.p, frame as f64, fs); mo.y += (x - mo.y) * mo.g; mac[k] = mo.y } }
            let md = set.md;
            let lvl_t = md.knob(0, &mac, set.level as f64).max(0.);
            let pitch_t = md.knob(1, &mac, set.pitch as f64).clamp(-48., 48.);
            let flt_t = md.knob(2, &mac, set.filter as f64).clamp(-1., 1.);
            let res_t = md.knob(3, &mac, set.res as f64).clamp(0., 1.);
            let eq_t: [f64; 3] = std::array::from_fn(|i| {
                let own = set.eq[i].clamp(0., 4.) as f64;
                // killed stays killed; else the band's dB moved and back to a gain
                if own == 0. || !md.has_mod(4 + i) { own } else { let db = md.knob(4 + i, &mac, 20. * own.log10()); 10f64.powf(db / 20.).clamp(0., 4.) }
            });
            if d.gain.is_nan() { d.gain = lvl_t }
            if d.pitch_s.is_nan() { d.pitch_s = pitch_t }
            if d.res_x.is_nan() { d.res_x = res_t }
            if d.eq_g[0].is_nan() { d.eq_g = eq_t }
            if d.prog.is_none() && !d.touching { d.gain = lvl_t; d.pitch_s = pitch_t; d.res_x = res_t; d.eq_g = eq_t; break 'deck }
            let smp = &*set.sample;
            let mips = set.mips.as_deref();
            if smp.l.is_empty() || set.len <= 0. { break 'deck }
            let (len, start) = (set.len, set.start);
            // silent and still: a stopped vinyl deck, settled, costs nothing
            if !d.touching && !set.hold && d.fade == 0. && d.lvl < 1e-6 && d.started {
                if let Some(p) = d.prog { if p.rate == 0. && ((p.ph0 - d.ph) * len).abs() < 1e-4 && d.dcx[0].abs() < 1e-6 && d.dcx[1].abs() < 1e-6 {
                    d.gain = lvl_t; d.pitch_s = pitch_t; d.res_x = res_t; d.eq_g = eq_t; break 'deck } }
            }
            // the pan's two sides; the level glides sample by sample (a macro on it never steps)
            let (gl, gr) = { let a = (set.pan.clamp(-1., 1.) as f64 + 1.) * std::f64::consts::FRAC_PI_4; (a.cos(), a.sin()) };
            // the crossfade at the loop's seam: 5 ms, at most a twentieth of the loop
            let xf = (0.005 / len).min(0.05);
            // the pitch: from where it was heard to where the macros have it, across the block
            let (p0, p1) = (d.pitch_s, pitch_t);
            d.pitch_s = pitch_t;
            let inv_fs = 1. / fs;
            let q_src = smp.sr * inv_fs;
            let rate_n = d.prog.map_or(0., |p| p.rate);
            let r_n = rate_n * len;
            let kl_on = set.keylock && d.kl.is_some();
            let ratio_1 = 2f64.powf(p1 / 12.);
            let (mut ratio_cur, ratio_step) = if p0 == p1 {
                (ratio_1, 1.0)
            } else {
                (2f64.powf(p0 / 12.), 2f64.powf((p1 - p0) / (12. * n as f64)))
            };
            let gstep = inv_fs / GRAIN;
            let full_lvl = if r_n.abs() > STOPPED { r_n.abs().clamp(0.25, 1.) } else { 1. };
            let (mut bl, mut br) = ([0f32; BLOCK], [0f32; BLOCK]);
            for s in 0..n {
                let ratio = if p0 == p1 { ratio_1 } else { ratio_cur *= ratio_step; ratio_cur };
                let shift = (ratio - 1.).abs() > 1e-6;
                let f = (frame + s as u64) as f64;
                if d.touching { touch_step(d, f, fs, coast) }
                else if let Some(p) = d.prog {
                    let want = p.ph0 + p.rate * (f - p.f0) * inv_fs;
                    let step_p = p.rate * inv_fs;
                    if !d.started { d.ph = want; d.last = want; d.started = true; d.anchor = [want; 2]; d.off = [0.; 2] }
                    else if d.soft > 0. { d.soft -= inv_fs; d.ph += step_p + (want - d.ph) * k_soft }
                    else if ((want - d.ph) * len).abs() > JUMP_AT { d.was = d.ph; d.was_v = (d.ph - d.last) * fs; d.fade = 1.; d.ph = want; d.last = want - step_p; d.anchor = [want; 2] }
                    else { d.ph += step_p + (want - d.ph) * k }
                }
                let v = (d.ph - d.last) * fs; d.last = d.ph;
                let r = v * len;
                let u = d.ph - d.ph.floor();
                let at = start + u * len;
                let near_train = !d.touching && r * r_n > 0. && (0.5..2.).contains(&(r / r_n));
                let want_kl = kl_on && near_train && r.abs() > STOPPED && (r - ratio).abs() > 1e-4 * ratio;
                let want_shift = shift && near_train && !kl_on;
                let was_off = d.shift_mix == 0.;
                d.shift_mix += ((want_shift as u8 as f64) - d.shift_mix) * xf_a;
                if !want_shift && d.shift_mix < 1e-4 { d.shift_mix = 0. }
                if want_shift && d.shift_mix > 1. - 1e-4 { d.shift_mix = 1. }
                if want_shift && was_off { d.anchor = [d.ph; 2]; d.off = [0.; 2]; d.g = [0., 0.5] }
                let rq = r * q_src;
                let kl_was_off = d.kl_mix == 0.;
                d.kl_mix += ((want_kl as u8 as f64) - d.kl_mix) * xf_a;
                if !want_kl && d.kl_mix < 1e-4 { d.kl_mix = 0. }
                if want_kl && d.kl_mix > 1. - 1e-4 { d.kl_mix = 1. }
                let keyed = if d.kl_mix > 0. {
                    let k = d.kl.as_mut().expect("keylock mix without a stretcher");
                    if kl_was_off { k.reset() }
                    // the grain's read: the pitch's ratio of the sample's own rate, in loop turns per output frame, the
                    // way the stylus goes
                    let st = ratio * q_src / (smp.sr * len) * if r < 0. { -1. } else { 1. };
                    let ons: &[crate::onset::Onset] = set.onsets.as_deref().map_or(&[], |v| v.as_slice());
                    let rd = |ph: f64| read_loop(smp, mips, ratio * q_src, start, len, xf, ph);
                    Some(k.tick(d.ph, v / fs, st, start, len, ons, &rd))
                } else { None };
                let plain = if d.shift_mix < 1. && d.kl_mix < 1. { read_loop(smp, mips, rq, start, len, xf, d.ph) } else { (0., 0.) };
                let (l, r_ch) = if d.kl_mix == 1. { (0., 0.) } else if d.shift_mix == 0. { plain } else {
                    // re-pitched: each grain reads on from its anchor at the ratio times the stylus's travel since;
                    // a raised cosine each, half a grain apart, so the two always sum to one
                    let (mut l, mut r) = (0., 0.);
                    for i in 0..2 {
                        d.g[i] += gstep;
                        if d.g[i] >= 1. {
                            d.g[i] -= 1.;
                            d.anchor[i] = d.ph;
                            // begin where the sound best continues the other grain, now at its loudest (WSOLA)
                            let j = 1 - i;
                            let qj = d.anchor[j] + d.off[j] + ratio * (d.ph - d.anchor[j]);
                            let to_t = |q: f64| start + (q - q.floor()) * len;
                            d.off[i] = best_offset(smp, to_t(d.ph), to_t(qj)) / len;
                        }
                        let w = 0.5 - 0.5 * fast_cos_turns(d.g[i]);
                        let (gl, gr) = read_loop(smp, mips, ratio * rq, start, len, xf, d.anchor[i] + d.off[i] + ratio * (d.ph - d.anchor[i]));
                        l += gl * w; r += gr * w;
                    }
                    let m = d.shift_mix;
                    (l * m + plain.0 * (1. - m), r * m + plain.1 * (1. - m))
                };
                // into and out of keylock: the two sounds at different pitches are unrelated, so an equal-power fade;
                // at nearly the same pitch they line up, so a straight one (no bump in level)
                let (l, r_ch) = match keyed {
                    None => (l, r_ch),
                    Some(k) if d.kl_mix == 1. => k,
                    Some(k) => {
                        let m = d.kl_mix;
                        let (a, b) = if (r - ratio).abs() > 0.02 { ((m * std::f64::consts::FRAC_PI_2).sin(), (m * std::f64::consts::FRAC_PI_2).cos()) } else { (m, 1. - m) };
                        (k.0 * a + l * b, k.1 * a + r_ch * b)
                    }
                };
                // slower than as recorded: low-passed at what the slowed sample still holds, so the interpolator's
                // images above it (grit on a slow drag) are not heard; at speed the cutoff sits near the top and is inaudible
                if d.lp_n == 0 {
                    let q_eff = if d.kl_mix > 0.5 { ratio * q_src } else { rq.abs() * if d.shift_mix > 0.5 { ratio } else { 1. } };
                    // a 4-pole Butterworth: two 2-pole sections, damped 0.765 and 1.848
                    let fc = (0.42 * q_eff * fs).clamp(30., 0.45 * fs);
                    if (fc - d.lp_fc).abs() > 1e-6 {
                        d.lp_fc = fc;
                        let g = (std::f64::consts::PI * fc * inv_fs).tan();
                        for (j, k) in [0.7654, 1.8478].into_iter().enumerate() {
                            let a1 = 1. / (1. + g * (g + k));
                            d.lp_a[j] = [a1, g * a1, g * g * a1];
                        }
                    }
                }
                d.lp_n = (d.lp_n + 1) & (LP_EVERY - 1);
                let lp = |st: &mut [f64; 2], a: [f64; 3], x: f64| {
                    let v3 = x - st[1];
                    let v1 = fmadd(a[0], st[0], a[1] * v3);
                    let v2 = fmadd(a[1], st[0], fmadd(a[2], v3, st[1]));
                    st[0] = fmadd(2., v1, -st[0]); st[1] = fmadd(2., v2, -st[1]);
                    v2
                };
                let a = d.lp_a;
                let l = lp(&mut d.lp[0], a[0], l); let l = lp(&mut d.lp[2], a[1], l);
                let r_ch = lp(&mut d.lp[1], a[0], r_ch); let r_ch = lp(&mut d.lp[3], a[1], r_ch);
                // the level follows the stylus: a slow drag is quiet, a reversal dips through nothing by itself
                let q = (r.abs() / full_lvl).min(1.);
                let g_t = if q >= 1. {
                    1.
                } else if (q - d.last_q).abs() <= 1e-12 {
                    d.last_gt
                } else {
                    let v = q.powf(LEVEL_POW);
                    d.last_q = q; d.last_gt = v; v
                };
                d.lvl += (g_t - d.lvl) * lvl_a;
                // stopped: vinyl fades to nothing, hold loops a slice from where it stopped at normal speed
                let stopped = r.abs() < STOPPED && (d.touching || r_n.abs() < STOPPED);
                let (mut yl, mut yr) = (l * d.lvl, r_ch * d.lvl);
                if d.fade > 0. {
                    d.was += d.was_v / fs;
                    let wu = d.was - d.was.floor();
                    let (ol, or) = read_q(smp, mips, d.was_v * len * q_src, start + wu * len);
                    let w = d.fade; d.fade = (d.fade - 1. / (JUMP * fs)).max(0.);
                    yl = yl * (1. - w) + ol * d.lvl * w; yr = yr * (1. - w) + or * d.lvl * w;
                }
                if set.hold {
                    if stopped && d.held < 1e-3 { d.hold_at = at; d.hold_t = 0. }
                    d.held += ((if stopped { 1. } else { 0. }) - d.held) * gate_a;
                    if d.held > 1e-4 {
                        let slice = (len * HOLD_PART).max(0.03);
                        d.hold_t += ratio / fs; if d.hold_t >= slice { d.hold_t -= slice }
                        let (hl, hr) = read_q(smp, mips, ratio * q_src, d.hold_at + d.hold_t);
                        // a short fade at the slice's ends, so the stutter does not click
                        let e = (d.hold_t / 0.003).min((slice - d.hold_t) / 0.003).min(1.);
                        yl = yl * (1. - d.held) + hl * e * d.held; yr = yr * (1. - d.held) + hr * e * d.held;
                    }
                }
                // DC blocker: a stylus at rest on a non-zero sample must not hold an offset
                for (c, y) in [(0, &mut yl), (1, &mut yr)] { d.dcx[c] += (*y - d.dcx[c]) * dc_a; let o = *y - d.dcx[c]; d.dc[c] = o; *y = o }
                d.gain += (lvl_t - d.gain) * gain_a;
                bl[s] = (yl * gl * d.gain) as f32; br[s] = (yr * gr * d.gain) as f32;
            }
            // the isolator: Linkwitz-Riley splits (24 dB an octave) at 250 Hz and 2.5 kHz, each band at its gain. Flat, it is
            // not run at all; it fades in and out over a few ms, so its phase shift never clicks
            // each band's gain ramps from where it was to where it is now across the block
            let (eq0, eq1) = (d.eq_g, eq_t);
            d.eq_g = eq_t;
            let flat = eq0.iter().chain(eq1.iter()).all(|g| (g - 1.).abs() < 1e-4);
            if !flat || d.eq_mix > 0. {
                let (lo, hi) = (self.eq_lo, self.eq_hi);
                let step = 1. / (0.01 * fs);
                let mut mix = d.eq_mix;
                for (c, b) in [(0, &mut bl), (1, &mut br)] {
                    let f = &mut d.eq_f[c];
                    mix = d.eq_mix;
                    for s in 0..n {
                        mix = if flat { (mix - step).max(0.) } else { (mix + step).min(1.) };
                        let x = b[s] as f64;
                        let (l1, h1) = f[0].run(&lo, x);
                        let (l, _) = f[1].run(&lo, l1);
                        let (_, rest) = f[2].run(&lo, h1);
                        let (m1, h2) = f[3].run(&hi, rest);
                        let (m, _) = f[4].run(&hi, m1);
                        let (_, h) = f[5].run(&hi, h2);
                        let u = (s + 1) as f64 / n as f64;
                        let g = |i: usize| eq0[i] + (eq1[i] - eq0[i]) * u;
                        let y = l * g(0) + m * g(1) + h * g(2);
                        b[s] = (x + (y - x) * mix) as f32;
                    }
                }
                d.eq_mix = mix;
            }
            // the DJ filter: the knob (and its resonance) glides sample by sample, its coefficients made anew every few
            // samples, so a macro sweeping it never steps; near the middle it fades out, so passing from low-pass to
            // high-pass is clean
            let target = flt_t;
            if d.flt_x != 0. || target != 0. {
                let mut made = false;
                for s in 0..n {
                    d.flt_x += (target - d.flt_x) * flt_a;
                    d.res_x += (res_t - d.res_x) * flt_a;
                    if d.flt_x.abs() < 1e-4 && target == 0. { d.flt_x = 0. }
                    let x = d.flt_x;
                    if x == 0. { continue }
                    if !made || (s & 7) == 0 {
                        made = true;
                        if !((x - d.flt_cf_x).abs() <= 1e-9 && (d.res_x - d.flt_cf_res).abs() <= 1e-9) {
                            d.flt_cf_x = x; d.flt_cf_res = d.res_x;
                            let fc = if x < 0. { 20000. * (80f64 / 20000.).powf(-x) } else { 20. * (10000f64 / 20.).powf(x) };
                            let k = std::f64::consts::SQRT_2 * (1. - d.res_x) + 0.12 * d.res_x;
                            d.flt_cf = SvfC::new(fc, fs, k);
                        }
                    }
                    let cf = d.flt_cf;
                    let wet = { let u = (x.abs() / 0.08).min(1.); u * u * (3. - 2. * u) };
                    for (c, b) in [(0, &mut bl), (1, &mut br)] {
                        let v = b[s] as f64;
                        let (l, h) = d.flt[c].run(&cf, v);
                        b[s] = (v + ((if x < 0. { l } else { h }) - v) * wet) as f32;
                    }
                }
            } else { d.res_x = res_t }
            aux.taps.add(d.part, 0, &bl[..n], &br[..n]);
            // dry, and into each field it stands in, each gliding from last block's amount
            let (a, b) = (d.sends_was, d.sends);
            let ramp = |x: f32, y: f32, s: usize| x + (y - x) * (s + 1) as f32 / n as f32;
            for s in 0..n { let g = ramp(a.dry, b.dry, s); out_l[s] += bl[s] * g; out_r[s] += br[s] * g; }
            for k in 0..FIELD_SLOTS {
                if a.amt[k] == 0. && b.amt[k] == 0. { continue }
                let (al, ar) = aux.take(k);
                for s in 0..n { let g = ramp(a.amt[k], b.amt[k], s); al[s] += bl[s] * g; ar[s] += br[s] * g; }
            }
            d.sends_was = b;
            }
            d.set = Some(set);
        }
    }
}

/// One frame of a hand on the disc: along the curve to the next point; at a point, a new curve from where the record
/// is and how fast it goes to the one after (so a late point is reached smoothly, never jumped to); with no point
/// ahead, coasting to a stop and holding there. The last point of a touch hands the record back to its program.
fn touch_step(d: &mut Deck, f: f64, fs: f64, coast: f64) {
    loop {
        if let Some(sg) = d.seg {
            // the point after has come since this curve was made: remake it from here, with the slope known
            if sg.guess && d.t_len > 0 && f < sg.fa + sg.h {
                seg_to(d, f, fs, sg.tf, sg.tp, sg.rel);
                continue;
            }
            if f < sg.fa + sg.h {
                let (c, u) = (sg.c, (f - sg.fa) / sg.h);
                d.ph = ((c[3] * u + c[2]) * u + c[1]) * u + c[0];
                d.vt = (c[1] + (2. * c[2] + 3. * c[3] * u) * u) / sg.h;
                return;
            }
            // arrived
            let c = sg.c;
            let end = c[0] + c[1] + c[2] + c[3];
            d.vt = (c[1] + 2. * c[2] + 3. * c[3]) / sg.h;
            d.prev_pt = Some((sg.tf, sg.tp));
            d.seg = None;
            if sg.rel {
                // let go: the record runs on as it was thrown until the program says otherwise, followed gently
                d.touching = false; d.t_len = 0;
                if !d.prog_new { d.prog = Some(DeckProg { f0: sg.fa + sg.h, ph0: end, rate: d.vt * fs }) }
                d.soft = SOFT;
                d.ph += d.vt;
                return;
            }
            continue;
        }
        if d.t_len == 0 {
            // nothing ahead: coast to a stop, and hold
            d.vt *= coast;
            d.ph += d.vt;
            return;
        }
        // the next point: the newest of any that are already due, else the next ahead
        let mut take = d.touch[d.t_head];
        let mut i = 1;
        while i < d.t_len && !take.2 {
            let nx = d.touch[(d.t_head + i) % TOUCHES];
            if nx.0 > f { break }
            take = nx; i += 1;
        }
        d.t_head = (d.t_head + i) % TOUCHES; d.t_len -= i;
        seg_to(d, f, fs, take.0, take.1, take.2);
    }
}

/// A curve from where the record is (the last frame's phase and speed) to point (tf, tp). The slope there is the
/// secant into it, and when the point after is known, the monotone (Fritsch-Carlson) blend of the two secants, so the
/// record stops at a turn of the finger and does not overshoot it.
fn seg_to(d: &mut Deck, f: f64, fs: f64, tf: f64, tp: f64, rel: bool) {
    let (f0, p0) = (f - 1., d.ph);
    let h = (tf - f0).max(SEG_MIN * fs);
    let (pf, pp) = d.prev_pt.unwrap_or((f0, p0));
    let d1 = (tp - pp) / (tf - pf).max(1.);
    let next = if rel || d.t_len == 0 { None } else { Some(d.touch[d.t_head]) };
    let m = match next {
        Some(nx) => { let d2 = (nx.1 - tp) / (nx.0 - tf).max(1.); if d1 * d2 <= 0. { 0. } else { 2. * d1 * d2 / (d1 + d2) } }
        None => d1,
    };
    let (va, vb) = (d.vt * h, m * h);
    let c = [p0, va, 3. * (tp - p0) - 2. * va - vb, 2. * (p0 - tp) + va + vb];
    d.seg = Some(Seg { fa: f0, h, c, tf, tp, rel, guess: next.is_none() && !rel });
}

/// The loop at phase `ph` (turns): its fraction of the way through, the seam crossfaded into what lies before the start.
#[inline]
/// How far from `t` (seconds, within ±SEARCH) the sample most resembles what lies from `t_ref` on: the shift that
/// lets a new grain take over from the playing one in phase, so overlapping grains do not beat.
fn best_offset(s: &Sample, t: f64, t_ref: f64) -> f64 {
    const SEARCH: f64 = 0.012;
    const WIN: f64 = 0.006;
    let n = s.l.len() as i64;
    let (w, r) = ((WIN * s.sr) as i64, (SEARCH * s.sr) as i64);
    let (a0, b0) = ((t * s.sr) as i64, (t_ref * s.sr) as i64);
    let hw = ((w + 1) / 2).max(0) as usize;
    let total_c = (2 * r + w + 2).max(0) as usize;
    let half_c = (total_c + 1) / 2;
    if hw <= 600 && half_c <= 3000 {
        let mut rb = [0.0f32; 600];
        let mut ce = [0.0f32; 3000];
        let mut co = [0.0f32; 3000];
        let at_f32 = |j: i64| -> f32 {
            if j >= 0 && j < n { s.l[j as usize] + s.r[j as usize] } else { 0.0 }
        };
        let rb = &mut rb[..hw];
        for m in 0..hw { rb[m] = at_f32(b0 + (m as i64) * 2); }
        let start_a = a0 - r;
        let ce = &mut ce[..half_c];
        let co = &mut co[..half_c];
        for m in 0..half_c {
            let base = start_a + (m as i64) * 2;
            ce[m] = at_f32(base);
            co[m] = at_f32(base + 1);
        }
        let score = |k: i64| -> f32 {
            let off = (k + r) as usize;
            let idx = off >> 1;
            let x = if (off & 1) == 0 { &ce[idx..idx + hw] } else { &co[idx..idx + hw] };
            let (mut xy, mut xx) = (0.0f32, 1e-9f32);
            for m in 0..hw {
                let xv = x[m];
                xy += xv * rb[m];
                xx += xv * xv;
            }
            xy / xx.sqrt()
        };
        let mut best = (0i64, f32::NEG_INFINITY);
        let mut k = -r;
        while k <= r {
            let v = score(k);
            if v > best.1 { best = (k, v); }
            k += 4;
        }
        let c = best.0;
        let lo = (c - 3).max(-r);
        let hi = (c + 3).min(r);
        for k in lo..=hi {
            let v = score(k);
            if v > best.1 { best = (k, v); }
        }
        return best.0 as f64 / s.sr;
    }
    let at = |j: i64| if j >= 0 && j < n { (s.l[j as usize] + s.r[j as usize]) as f64 } else { 0. };
    let score = |k: i64| {
        let (mut xy, mut xx) = (0., 1e-9);
        let mut j = 0; while j < w { let x = at(a0 + k + j); xy += x * at(b0 + j); xx += x * x; j += 2 }
        xy / xx.sqrt()
    };
    let mut best = (0i64, f64::NEG_INFINITY);
    let mut k = -r; while k <= r { let v = score(k); if v > best.1 { best = (k, v) } k += 4 }
    let c = best.0;
    for k in (c - 3)..=(c + 3) { let v = score(k); if v > best.1 { best = (k, v) } }
    best.0 as f64 / s.sr
}
fn read_loop(smp: &Sample, mips: Option<&Mips>, q: f64, start: f64, len: f64, xf: f64, ph: f64) -> (f64, f64) {
    let u = ph - ph.floor();
    let at = start + u * len;
    let (mut l, mut r) = read_q(smp, mips, q, at);
    if u > 1. - xf {
        let w = (u - (1. - xf)) / xf;
        let (l2, r2) = read_q(smp, mips, q, at - len);
        let (a, b) = ((w * std::f64::consts::FRAC_PI_2).cos(), (w * std::f64::consts::FRAC_PI_2).sin());
        l = l * a + l2 * b; r = r * a + r2 * b;
    }
    (l, r)
}

/// The sample at `t` seconds read `q` source frames per output frame: past 1, from the levels that hold nothing the
/// speed would fold back (two, blended by how far between them q is); else, or outside the levels, the sample itself.
#[inline]
fn read_q(s: &Sample, mips: Option<&Mips>, q: f64, t: f64) -> (f64, f64) {
    let q = q.abs();
    let Some(m) = mips else { return read(s, t) };
    if q <= 1. || t < m.from || t >= m.to { return read(s, t) }
    let lam = q.log2().min(m.levels.len() as f64);
    let i = lam.floor() as usize;
    let w = lam - i as f64;
    let at = |lv: usize| -> (f64, f64) {
        if lv == 0 { return read(s, t) }
        let [l, r] = &m.levels[lv - 1];
        let sr = s.sr / (1u32 << lv) as f64;
        (herm(l, (t - m.from) * sr), herm(r, (t - m.from) * sr))
    };
    let a = at(i);
    if w < 1e-6 || i >= m.levels.len() { return a }
    let b = at(i + 1);
    (a.0 + (b.0 - a.0) * w, a.1 + (b.1 - a.1) * w)
}
/// `v` at fractional frame `x` (cubic Hermite); outside it, silence.
#[inline]
fn herm(v: &[f32], x: f64) -> f64 {
    let i = x.floor();
    let fr = x - i;
    let i = i as i64;
    let n = v.len() as i64;
    let at = |j: i64| if j >= 0 && j < n { v[j as usize] as f64 } else { 0. };
    let (y0, y1, y2, y3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2. * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * fr + c2) * fr + c1) * fr + y1
}
/// The sample at `t` seconds (cubic Hermite between frames); outside the sample, silence.
#[inline]
fn read(s: &Sample, t: f64) -> (f64, f64) {
    let x = t * s.sr;
    let i = x.floor();
    let fr = x - i;
    let i = i as i64;
    let n = s.l.len() as i64;
    let at = |v: &Vec<f32>, j: i64| if j >= 0 && j < n { v[j as usize] as f64 } else { 0. };
    let h = |v: &Vec<f32>| {
        let (y0, y1, y2, y3) = (at(v, i - 1), at(v, i), at(v, i + 1), at(v, i + 2));
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2. * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * fr + c2) * fr + c1) * fr + y1
    };
    (h(&s.l), h(&s.r))
}
