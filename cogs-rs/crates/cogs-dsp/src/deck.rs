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

use std::sync::Arc;

/// A sample in memory, de-interleaved, at its own rate.
#[derive(Debug)]
pub struct Sample { pub l: Vec<f32>, pub r: Vec<f32>, pub sr: f64 }
impl Sample {
    pub fn secs(&self) -> f64 { self.l.len() as f64 / self.sr }
}

/// A deck's settings: which sample, the loop (seconds into it), how it stops, and its level and pan.
#[derive(Clone, Debug)]
pub struct DeckSet { pub sample: Arc<Sample>, pub start: f64, pub len: f64, pub hold: bool, pub level: f32, pub pan: f32, pub pitch: f32 }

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
}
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
    /// replaced samples, kept so their memory is not freed on the audio thread
    pub(crate) retired: Vec<Arc<Sample>>,
}

impl Decks {
    pub fn new(fs: f64, max: usize) -> Self {
        Decks { fs, decks: Vec::with_capacity(max), follow: 1. - (-1. / (0.004 * fs)).exp(), retired: Vec::with_capacity(32) }
    }
    /// A deck's playhead (loop turns, unwrapped), for tests.
    pub fn phase(&self, part: u32) -> Option<f64> { self.decks.iter().find(|d| d.part == part).map(|d| d.ph) }
    pub fn active(&self) -> usize { self.decks.iter().filter(|d| d.set.is_some()).count() }
    fn retire(&mut self, s: Option<DeckSet>) {
        if let Some(s) = s { if self.retired.len() < self.retired.capacity() { self.retired.push(s.sample) } }
    }
    fn slot(&mut self, part: u32) -> Option<&mut Deck> {
        if let Some(i) = self.decks.iter().position(|d| d.part == part) { return self.decks.get_mut(i) }
        if self.decks.len() == self.decks.capacity() { return None }
        self.decks.push(Deck { part, set: None, prog: None, ph: 0., last: 0., started: false, gate: 0., held: 0., hold_at: 0., hold_t: 0., dc: [0.; 2], dcx: [0.; 2], was: 0., was_v: 0., fade: 0., g: [0., 0.5], anchor: [0.; 2], off: [0.; 2],
            touch: [(0., 0., false); TOUCHES], t_head: 0, t_len: 0, touching: false, seg: None, prev_pt: None, t_off: 0., vt: 0., prog_new: false, soft: 0., lvl: 0., shift_mix: 0. });
        self.decks.last_mut()
    }
    pub fn set(&mut self, part: u32, set: Option<DeckSet>) {
        let old = match self.slot(part) { Some(d) => std::mem::replace(&mut d.set, set), None => set };
        self.retire(old);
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
    pub fn remove(&mut self, part: u32) {
        if let Some(i) = self.decks.iter().position(|d| d.part == part) { let d = self.decks.swap_remove(i); self.retire(d.set) }
    }
    pub fn panic(&mut self) { for d in &mut self.decks { d.prog = None; d.gate = 0.; d.held = 0.; d.touching = false; d.t_len = 0; d.seg = None; d.lvl = 0. } }

    /// Add `n` frames from `frame` into the dry bus.
    pub fn process(&mut self, frame: u64, n: usize, out_l: &mut [f32], out_r: &mut [f32]) {
        let (fs, k) = (self.fs, self.follow);
        let k_soft = 1. - (-1. / (SOFT_TAU * fs)).exp();
        let dc_a = 1. - (-2. * std::f64::consts::PI * 12. / fs).exp();
        let gate_a = 1. - (-1. / (0.006 * fs)).exp();
        let lvl_a = 1. - (-1. / (0.001 * fs)).exp();
        let xf_a = 1. - (-1. / (SHIFT_XF * fs)).exp();
        let coast = (-1. / (COAST * fs)).exp();
        for d in &mut self.decks {
            // the settings held apart from the deck for the block (the deck's state is changed as it plays)
            let Some(set) = d.set.clone() else { continue };
            if d.prog.is_none() && !d.touching { continue }
            let smp = &*set.sample;
            if smp.l.is_empty() || set.len <= 0. { continue }
            let (len, start) = (set.len, set.start);
            // silent and still: a stopped vinyl deck, settled, costs nothing
            if !d.touching && !set.hold && d.fade == 0. && d.lvl < 1e-6 && d.started {
                if let Some(p) = d.prog { if p.rate == 0. && ((p.ph0 - d.ph) * len).abs() < 1e-4 && d.dcx[0].abs() < 1e-6 && d.dcx[1].abs() < 1e-6 { continue } }
            }
            let (gl, gr) = { let a = (set.pan.clamp(-1., 1.) as f64 + 1.) * std::f64::consts::FRAC_PI_4; (set.level as f64 * a.cos(), set.level as f64 * a.sin()) };
            // the crossfade at the loop's seam: 5 ms, at most a twentieth of the loop
            let xf = (0.005 / len).min(0.05);
            let ratio = 2f64.powf(set.pitch.clamp(-48., 48.) as f64 / 12.);
            let shift = (ratio - 1.).abs() > 1e-6;
            let gstep = 1. / (GRAIN * fs);
            for s in 0..n {
                let f = (frame + s as u64) as f64;
                let rate_n = d.prog.map_or(0., |p| p.rate);
                if d.touching { touch_step(d, f, fs, coast) }
                else if let Some(p) = d.prog {
                    let want = p.ph0 + p.rate * (f - p.f0) / fs;
                    if !d.started { d.ph = want; d.last = want; d.started = true; d.anchor = [want; 2]; d.off = [0.; 2] }
                    else if d.soft > 0. { d.soft -= 1. / fs; d.ph += p.rate / fs + (want - d.ph) * k_soft }
                    else if ((want - d.ph) * len).abs() > JUMP_AT { d.was = d.ph; d.was_v = (d.ph - d.last) * fs; d.fade = 1.; d.ph = want; d.last = want - p.rate / fs; d.anchor = [want; 2] }
                    else { d.ph += p.rate / fs + (want - d.ph) * k }
                }
                let v = (d.ph - d.last) * fs; d.last = d.ph;
                // the playback ratio: seconds of the sample per second (1: as recorded), the stylus's and the train's
                let (r, r_n) = (v * len, rate_n * len);
                // the stylus at the phase: its loop fraction, read with the seam crossfaded into what lies before the start
                let u = d.ph - d.ph.floor();
                let at = start + u * len;
                // re-pitched only near the train's own speed, with no hand on it: a scratch is heard as it is cut
                let want_shift = shift && !d.touching && r * r_n > 0. && (0.5..2.).contains(&(r / r_n));
                let was_off = d.shift_mix == 0.;
                d.shift_mix += ((want_shift as u8 as f64) - d.shift_mix) * xf_a;
                if !want_shift && d.shift_mix < 1e-4 { d.shift_mix = 0. }
                if want_shift && d.shift_mix > 1. - 1e-4 { d.shift_mix = 1. }
                if want_shift && was_off { d.anchor = [d.ph; 2]; d.off = [0.; 2]; d.g = [0., 0.5] }
                let plain = if d.shift_mix < 1. { read_loop(smp, start, len, xf, d.ph) } else { (0., 0.) };
                let (l, r_ch) = if d.shift_mix == 0. { plain } else {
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
                        let w = 0.5 - 0.5 * (std::f64::consts::TAU * d.g[i]).cos();
                        let (gl, gr) = read_loop(smp, start, len, xf, d.anchor[i] + d.off[i] + ratio * (d.ph - d.anchor[i]));
                        l += gl * w; r += gr * w;
                    }
                    let m = d.shift_mix;
                    (l * m + plain.0 * (1. - m), r * m + plain.1 * (1. - m))
                };
                // the level follows the stylus: a slow drag is quiet, a reversal dips through nothing by itself
                let full = if r_n.abs() > STOPPED { r_n.abs().clamp(0.25, 1.) } else { 1. };
                let q = (r.abs() / full).min(1.);
                let g_t = if q >= 1. { 1. } else { q.powf(LEVEL_POW) };
                d.lvl += (g_t - d.lvl) * lvl_a;
                // stopped: vinyl fades to nothing, hold loops a slice from where it stopped at normal speed
                let stopped = r.abs() < STOPPED && (d.touching || r_n.abs() < STOPPED);
                let (mut yl, mut yr) = (l * d.lvl, r_ch * d.lvl);
                if d.fade > 0. {
                    d.was += d.was_v / fs;
                    let wu = d.was - d.was.floor();
                    let (ol, or) = read(smp, start + wu * len);
                    let w = d.fade; d.fade = (d.fade - 1. / (JUMP * fs)).max(0.);
                    yl = yl * (1. - w) + ol * d.lvl * w; yr = yr * (1. - w) + or * d.lvl * w;
                }
                if set.hold {
                    if stopped && d.held < 1e-3 { d.hold_at = at; d.hold_t = 0. }
                    d.held += ((if stopped { 1. } else { 0. }) - d.held) * gate_a;
                    if d.held > 1e-4 {
                        let slice = (len * HOLD_PART).max(0.03);
                        d.hold_t += ratio / fs; if d.hold_t >= slice { d.hold_t -= slice }
                        let (hl, hr) = read(smp, d.hold_at + d.hold_t);
                        // a short fade at the slice's ends, so the stutter does not click
                        let e = (d.hold_t / 0.003).min((slice - d.hold_t) / 0.003).min(1.);
                        yl = yl * (1. - d.held) + hl * e * d.held; yr = yr * (1. - d.held) + hr * e * d.held;
                    }
                }
                // DC blocker: a stylus at rest on a non-zero sample must not hold an offset
                for (c, y) in [(0, &mut yl), (1, &mut yr)] { d.dcx[c] += (*y - d.dcx[c]) * dc_a; let o = *y - d.dcx[c]; d.dc[c] = o; *y = o }
                out_l[s] += (yl * gl) as f32; out_r[s] += (yr * gr) as f32;
            }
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
    let at = |j: i64| if j >= 0 && j < n { (s.l[j as usize] + s.r[j as usize]) as f64 } else { 0. };
    let score = |k: i64| {
        let (mut xy, mut xx) = (0., 1e-9);
        let mut j = 0; while j < w { let x = at(a0 + k + j); xy += x * at(b0 + j); xx += x * x; j += 2 }
        xy / xx.sqrt()
    };
    // coarse, then fine about the best
    let mut best = (0i64, f64::NEG_INFINITY);
    let mut k = -r; while k <= r { let v = score(k); if v > best.1 { best = (k, v) } k += 4 }
    let c = best.0;
    for k in (c - 3)..=(c + 3) { let v = score(k); if v > best.1 { best = (k, v) } }
    best.0 as f64 / s.sr
}
fn read_loop(smp: &Sample, start: f64, len: f64, xf: f64, ph: f64) -> (f64, f64) {
    let u = ph - ph.floor();
    let at = start + u * len;
    let (mut l, mut r) = read(smp, at);
    if u > 1. - xf {
        let w = (u - (1. - xf)) / xf;
        let (l2, r2) = read(smp, at - len);
        let (a, b) = ((w * std::f64::consts::FRAC_PI_2).cos(), (w * std::f64::consts::FRAC_PI_2).sin());
        l = l * a + l2 * b; r = r * a + r2 * b;
    }
    (l, r)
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
