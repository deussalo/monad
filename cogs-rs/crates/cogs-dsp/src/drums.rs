//! The drums: in the HTML build each hit is a WebAudio graph on the drum bus (`drum()` in sim.js): tuned oscillators
//! and filtered noise under one exponentially decaying gain, an optional darkening low-pass and an equal-power panner.
//! Here each hit is a voice from a pool that renders exactly that graph: band-limited oscillators with their
//! exponential sweeps, looped white noise through WebAudio's biquads, and the same gain automation.

use crate::{fmadd, Aux, Rng, Sends, BLOCK, FIELD_SLOTS};
use serde_json::Value;
use std::f64::consts::{PI, TAU};

pub const DRUM_KINDS: [&str; 10] = ["kick", "snare", "hat", "tom", "clap", "rim", "cowbell", "wood", "cymbal", "unused"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrumKind { Kick, Snare, Hat, Tom, Clap, Rim, Cowbell, Wood, Cymbal }
impl DrumKind {
    pub fn from_name(s: &str) -> Option<Self> {
        use DrumKind::*;
        Some(match s { "kick" => Kick, "snare" => Snare, "hat" => Hat, "tom" => Tom, "clap" => Clap, "rim" => Rim, "cowbell" => Cowbell, "wood" => Wood, "cymbal" => Cymbal, _ => return None })
    }
    pub fn name(self) -> &'static str { DRUM_KINDS[self as usize] }
    /// [key, label, min, max, step]: VOICE_DEFS for this kind.
    pub fn defs(self) -> &'static [(&'static str, &'static str, f64, f64, f64)] {
        use DrumKind::*;
        match self {
            Kick => &[("tune", "tune Hz", 20., 200., 1.), ("sweep", "sweep x", 1., 10., 0.1), ("pdecay", "p decay s", 0.005, 0.3, 0.001), ("decay", "decay s", 0.02, 2., 0.01)],
            Snare => &[("tune", "tune Hz", 60., 600., 1.), ("tone", "tone", 0., 1., 0.01), ("cutoff", "cutoff Hz", 200., 12000., 10.), ("decay", "decay s", 0.02, 1., 0.005)],
            Hat => &[("cutoff", "cutoff Hz", 1000., 16000., 10.), ("decay", "decay s", 0.005, 1., 0.005)],
            Tom => &[("tune", "tune Hz", 40., 400., 1.), ("sweep", "sweep x", 1., 4., 0.1), ("pdecay", "p decay s", 0.005, 0.3, 0.001), ("tone", "tone", 0., 1., 0.01), ("decay", "decay s", 0.02, 2., 0.01)],
            Clap => &[("cutoff", "cutoff Hz", 300., 6000., 10.), ("spread", "spread s", 0.003, 0.04, 0.001), ("decay", "decay s", 0.05, 1., 0.005)],
            Rim => &[("tune", "tune Hz", 400., 4000., 10.), ("decay", "decay s", 0.01, 0.5, 0.005)],
            Cowbell => &[("tune", "tune Hz", 200., 1200., 1.), ("decay", "decay s", 0.02, 2., 0.01)],
            Wood => &[("tune", "tune Hz", 500., 5000., 10.), ("decay", "decay s", 0.01, 0.5, 0.005)],
            Cymbal => &[("cutoff", "cutoff Hz", 1000., 12000., 10.), ("tone", "tone", 0., 1., 0.01), ("decay", "decay s", 0.1, 4., 0.01)],
        }
    }
}

/// A drum part's knobs; a kind uses those its VOICE_DEFS name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumVoice { pub kind: DrumKind, pub tune: f64, pub sweep: f64, pub pdecay: f64, pub decay: f64, pub tone: f64, pub cutoff: f64, pub spread: f64 }
impl DrumVoice {
    /// The kind's defaults (VOICES in sim.js).
    pub fn new(kind: DrumKind) -> Self {
        use DrumKind::*;
        let z = DrumVoice { kind, tune: 0., sweep: 1., pdecay: 0.05, decay: 0.3, tone: 0., cutoff: 1000., spread: 0.011 };
        match kind {
            Kick => DrumVoice { tune: 52., sweep: 3., pdecay: 0.045, decay: 0.35, ..z },
            Snare => DrumVoice { tune: 190., tone: 0.35, cutoff: 1800., decay: 0.16, ..z },
            Hat => DrumVoice { cutoff: 7500., decay: 0.045, ..z },
            Tom => DrumVoice { tune: 110., sweep: 1.6, pdecay: 0.08, tone: 0.15, decay: 0.4, ..z },
            Clap => DrumVoice { cutoff: 1300., spread: 0.011, decay: 0.25, ..z },
            Rim => DrumVoice { tune: 1700., decay: 0.06, ..z },
            Cowbell => DrumVoice { tune: 560., decay: 0.3, ..z },
            Wood => DrumVoice { tune: 2200., decay: 0.04, ..z },
            Cymbal => DrumVoice { cutoff: 5500., tone: 0.4, decay: 1.4, ..z },
        }
    }
    /// A save's drum voice (`kind` and its knobs), clamped to the knobs' ranges; None if the kind is not a drum.
    pub fn from_json(j: &Value) -> Option<Self> {
        let kind = DrumKind::from_name(j.get("kind")?.as_str()?)?;
        let mut v = Self::new(kind);
        for &(k, _, lo, hi, _) in kind.defs() {
            let Some(x) = j.get(k).map(crate::patch::js_num).filter(|x| x.is_finite()) else { continue };
            let x = x.clamp(lo, hi);
            match k { "tune" => v.tune = x, "sweep" => v.sweep = x, "pdecay" => v.pdecay = x, "decay" => v.decay = x, "tone" => v.tone = x, "cutoff" => v.cutoff = x, _ => v.spread = x }
        }
        Some(v)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Wave { Sine, Tri, Square }
#[derive(Clone, Copy, PartialEq)]
enum Filt { Bp, Hp }
#[derive(Clone, Copy)]
enum Src {
    Off,
    Osc {
        wave: Wave, f0: f64, f1: f64, sweep_end: f64, f_step: f64, f_cur: f64, f_init: bool,
        rc: f64, rs: f64, sn: f64, cs: f64, rot_init: bool,
        gain: f64, at: f64, stop: f64, ph: f64,
    },
    Hiss {
        gain: f64, at: f64, to: f64, stop: f64, ramped: bool, g_step: f64, g_cur: f64, g_init: bool,
        c: [f64; 5], z: [f64; 4],
    },
}

#[derive(Clone, Copy)]
struct Hit {
    on: bool, at: f64, end: f64, stop: f64,
    amp: f64, amp_step: f64, amp_cur: f64, amp_init: bool,
    gl: f64, gr: f64,
    dark: Option<([f64; 5], [f64; 4])>, src: [Src; 5], n_src: u8, sends: Sends,
}

/// WebAudio's biquads (Chrome's): bandpass Q is linear; highpass and lowpass Q is resonance in dB.
fn wa_biquad(kind: u8, f: f64, q: f64, fs: f64) -> [f64; 5] {
    let nf = f / (fs * 0.5);
    let w = PI * nf.clamp(0., 1.); let (cs, sn) = (w.cos(), w.sin());
    let (b0, b1, b2, a0, a1, a2);
    match kind {
        0 | 1 if nf >= 1. => return if kind == 0 { [1., 0., 0., 0., 0.] } else { [0., 0., 0., 0., 0.] },
        0 | 1 => {
            let g = 10f64.powf(-0.05 * q); let al = 0.5 * sn * g;
            if kind == 0 { b0 = (1. - cs) / 2.; b1 = 1. - cs; b2 = b0; } else { b0 = (1. + cs) / 2.; b1 = -(1. + cs); b2 = b0; }
            a0 = 1. + al; a1 = -2. * cs; a2 = 1. - al;
        }
        _ => {
            if nf >= 1. || nf <= 0. { return [0.; 5]; }
            let al = sn / (2. * q.max(1e-4));
            b0 = al; b1 = 0.; b2 = -al; a0 = 1. + al; a1 = -2. * cs; a2 = 1. - al;
        }
    }
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}
/// Direct Form I biquad with feedforward computed first so only 1 FMA lies on the y[n-1] feedback path.
#[inline(always)]
fn bq_step(c0: f64, c1: f64, c2: f64, c3: f64, c4: f64, z0: &mut f64, z1: &mut f64, z2: &mut f64, z3: &mut f64, x: f64) -> f64 {
    let ff = fmadd(c0, x, fmadd(c1, *z0, fmadd(c2, *z1, -c4 * *z3)));
    let y = fmadd(-c3, *z2, ff);
    *z1 = *z0; *z0 = x; *z3 = *z2; *z2 = y;
    y
}
/// exponentialRampToValueAtTime from v0 at t0 to v1 at t1, read at t (held at v1 after); cold-only fallback.
#[inline]
fn ramp_at(v0: f64, v1: f64, t0: f64, t1: f64, t: f64) -> f64 {
    if t >= t1 { v1 } else if t <= t0 { v0 } else { v0 * (v1 / v0).powf((t - t0) / (t1 - t0)) }
}
/// Exact sin(2*pi*ph) for ph in [0, 1), 13th-order FMA polynomial (<7e-10 error, zero LUT, zero libm).
#[inline(always)]
fn fast_sin_turns(ph: f64) -> f64 {
    let u = if ph > 0.75 { ph - 1.0 } else if ph > 0.25 { 0.5 - ph } else { ph };
    let x = TAU * u;
    let x2 = x * x;
    let p = fmadd(1.0 / 6_227_020_800.0_f64, x2, -1.0 / 39_916_800.0);
    let p = fmadd(p, x2, 1.0 / 362_880.0);
    let p = fmadd(p, x2, -1.0 / 5_040.0);
    let p = fmadd(p, x2, 1.0 / 120.0);
    let p = fmadd(p, x2, -1.0 / 6.0);
    x * fmadd(p, x2, 1.0)
}
/// Exact (sin(2*pi*ph), cos(2*pi*ph)) for ph in [0, 1), zero LUT, zero libm.
#[inline]
fn fast_sincos_turns(ph: f64) -> (f64, f64) {
    let sn = fast_sin_turns(ph);
    let ph_c = ph + 0.25;
    let cs = fast_sin_turns(if ph_c >= 1.0 { ph_c - 1.0 } else { ph_c });
    (sn, cs)
}
#[inline(always)]
fn blep(t: f64, dt: f64) -> f64 {
    if t < dt { let x = t / dt; x + x - x * x - 1. } else if t > 1. - dt { let x = (t - 1.) / dt; x * x + x + x + 1. } else { 0. }
}
/// First sample index s in 0..=n where `t0 + s * dt >= t_mark`.
#[inline(always)]
fn sample_at(t0: f64, dt: f64, fs: f64, n: usize, t_mark: f64) -> usize {
    if t_mark <= t0 { return 0; }
    let rel = (t_mark - t0) * fs;
    let mut s = if rel >= n as f64 { n } else { rel.ceil() as usize };
    while s > 0 && t0 + (s - 1) as f64 * dt >= t_mark { s -= 1; }
    while s < n && t0 + s as f64 * dt < t_mark { s += 1; }
    s
}
/// Chrome normalises its built-in square to a peak of 1, Gibbs overshoot included.
const SQUARE_NORM: f64 = 0.85;

pub struct Drums { fs: f64, hits: Vec<Hit>, rng: Rng, pub dropped: u32 }
impl Drums {
    pub fn new(fs: f64, voices: usize, _max_block: usize) -> Self {
        Drums {
            fs,
            hits: vec![Hit {
                on: false, at: 0., end: 0., stop: 0.,
                amp: 0., amp_step: 1., amp_cur: 0., amp_init: false,
                gl: 0., gr: 0., dark: None, src: [Src::Off; 5], n_src: 0, sends: Sends::default(),
            }; voices],
            rng: Rng::new(0xd0d0_cafe), dropped: 0,
        }
    }
    pub fn panic(&mut self) { for h in &mut self.hits { h.on = false; } }
    pub fn active(&self) -> usize { self.hits.iter().filter(|h| h.on).count() }
    /// A hit at frame `at`: the graph drum() builds, as a voice.
    #[cold]
    #[inline(never)]
    pub fn hit(&mut self, at: u64, v: &DrumVoice, amp: f64, pan: f64, dark: f64, sends: Sends) {
        let fs = self.fs;
        let i = match self.hits.iter().position(|h| !h.on) {
            Some(i) => i,
            None => { self.dropped += 1; self.hits.iter().enumerate().min_by(|a, b| a.1.at.total_cmp(&b.1.at)).map(|x| x.0).unwrap_or(0) }
        };
        let w = at as f64 / fs; let end = w + v.decay;
        let x = (pan.clamp(-1., 1.) + 1.) / 2.;
        let amp0 = amp.max(1e-9);
        let amp_step = if end > w { (1e-4 / amp0).powf(1. / ((end - w) * fs)) } else { 1. };
        let mut h = Hit {
            on: true, at: w, end, stop: 0.,
            amp: amp0, amp_step, amp_cur: amp0, amp_init: false,
            gl: (x * PI / 2.).cos(), gr: (x * PI / 2.).sin(),
            dark: None, src: [Src::Off; 5], n_src: 0, sends,
        };
        if dark > 0.02 { h.dark = Some((wa_biquad(0, 16000. * (-dark * 3.2).exp(), 1., fs), [0.; 4])); }
        let mut n = 0;
        let mut osc = |h: &mut Hit, wave, f0: f64, gain, f1: f64, sweep: f64| {
            let (sweep_end, f_step) = if f0 != f1 && sweep > 0. {
                (w + sweep, (f1 / f0).powf(1. / (sweep * fs)))
            } else {
                (w, 1.)
            };
            let (rs, rc) = if wave == Wave::Sine {
                let dw = TAU * (f1 / fs);
                (dw.sin(), dw.cos())
            } else { (0., 1.) };
            h.src[n] = Src::Osc {
                wave, f0, f1, sweep_end, f_step, f_cur: f0, f_init: false,
                rc, rs, sn: 0., cs: 1., rot_init: false,
                gain, at: w, stop: end + 0.02, ph: 0.,
            };
            n += 1;
        };
        use DrumKind::*;
        let mut hisses: [(Filt, f64, f64, f64, f64); 4] = [(Filt::Bp, 0., 0., 0., 0.); 4];
        let mut nh = 0;
        let mut hiss = |filt, cutoff, gain, a: f64, to: f64| { hisses[nh] = (filt, cutoff, gain, a, to); nh += 1; };
        match v.kind {
            Kick => osc(&mut h, Wave::Sine, v.tune * v.sweep, 1., v.tune, v.pdecay),
            Snare => { hiss(Filt::Bp, v.cutoff, 1. - v.tone, w, end); osc(&mut h, Wave::Tri, v.tune, v.tone, v.tune, 0.); }
            Hat => hiss(Filt::Hp, v.cutoff, 1., w, end),
            Tom => { osc(&mut h, Wave::Sine, v.tune * v.sweep, 1. - v.tone, v.tune, v.pdecay); hiss(Filt::Bp, v.tune * 8., v.tone, w, w + 0.03); }
            Clap => { for i in 0..3 { let a = w + i as f64 * v.spread; hiss(Filt::Bp, v.cutoff, 0.8, a, a + v.spread * 0.9); } hiss(Filt::Bp, v.cutoff, 0.6, w + 3. * v.spread, end); }
            Rim => { osc(&mut h, Wave::Tri, v.tune, 0.6, v.tune, 0.); osc(&mut h, Wave::Square, v.tune * 1.78, 0.3, v.tune * 1.78, 0.); hiss(Filt::Hp, v.tune * 2., 0.5, w, w + 0.008); }
            Cowbell => { osc(&mut h, Wave::Square, v.tune, 0.5, v.tune, 0.); osc(&mut h, Wave::Square, v.tune * 1.48, 0.5, v.tune * 1.48, 0.); }
            Wood => osc(&mut h, Wave::Sine, v.tune, 1., v.tune * 0.9, v.decay),
            Cymbal => { hiss(Filt::Hp, v.cutoff, 1. - v.tone, w, end); for r in [1., 1.34, 1.71, 2.26] { osc(&mut h, Wave::Square, v.cutoff * 0.11 * r, v.tone * 0.18, v.cutoff * 0.11 * r, 0.); } }
        }
        for &(filt, cutoff, gain, a, to) in &hisses[..nh] {
            let c = if filt == Filt::Bp { wa_biquad(2, cutoff, 0.8, fs) } else { wa_biquad(1, cutoff, 0.8, fs) };
            let ramped = to < end;
            let g_step = if ramped && to > a { (1e-4 / gain.max(1e-9)).powf(1. / ((to - a) * fs)) } else { 1. };
            h.src[n] = Src::Hiss { gain, at: a, to, stop: to + 0.02, ramped, g_step, g_cur: gain, g_init: false, c, z: [0.; 4] };
            n += 1;
        }
        h.n_src = n as u8;
        h.stop = h.src[..n].iter().map(|s| match s { Src::Osc { stop, .. } | Src::Hiss { stop, .. } => *stop, Src::Off => 0. }).fold(0., f64::max);
        self.hits[i] = h;
    }
    /// One block of every sounding hit into dry (added, at each hit's dry level) and the field slots by its sends.
    pub(crate) fn process(&mut self, frame: u64, n: usize, dry_l: &mut [f32], dry_r: &mut [f32], aux: &mut Aux) {
        let fs = self.fs;
        let dt = 1. / fs;
        let t0 = frame as f64 / fs;
        let t1 = t0 + n as f64 * dt;
        let dl_all = &mut dry_l[..n];
        let dr_all = &mut dry_r[..n];
        let mut b = [0.0f64; BLOCK];
        let mut rng = self.rng.clone();
        for h in self.hits.iter_mut() {
            if !h.on { continue; }
            if t0 > h.stop { h.on = false; continue; }
            if t1 <= h.at { continue; }
            let sd = h.sends;
            let s0_hit = sample_at(t0, dt, fs, n, h.at);
            let s_end = sample_at(t0, dt, fs, n, h.end).clamp(s0_hit, n);
            let mut g_hit = if s0_hit < s_end {
                if !h.amp_init {
                    h.amp_init = true;
                    let ts = t0 + s0_hit as f64 * dt;
                    h.amp_cur = if ts <= h.at { h.amp } else { ramp_at(h.amp, 1e-4, h.at, h.end, ts) };
                }
                h.amp_cur
            } else {
                h.amp_init = true;
                1e-4
            };
            let amp_step = h.amp_step;
            let gl_dry = h.gl * sd.dry as f64;
            let gr_dry = h.gr * sd.dry as f64;

            // Fast fused path for single-source hits without dark LP, field sends, or taps (Kick, Hat, Wood)
            if h.n_src == 1 && h.dark.is_none() && sd.tap == crate::tap::NO_TAP && !sd.any() {
                match &mut h.src[0] {
                    Src::Osc { wave: Wave::Sine, f0, f1, sweep_end, f_step, f_cur, f_init, rc, rs, sn, cs, rot_init, gain, at, stop, ph } => {
                        if t0 < *stop && t1 > *at {
                            let s0 = sample_at(t0, dt, fs, n, *at);
                            let s1 = sample_at(t0, dt, fs, n, *stop);
                            if s0 < s1 {
                                // advance hit gain if osc starts after hit (never true for Kick/Wood, but safe)
                                if s0 > s0_hit {
                                    let skip = s0.min(s_end) - s0_hit;
                                    if skip > 0 { g_hit *= amp_step.powi(skip as i32); }
                                }
                                let s_sw = if *sweep_end > *at { sample_at(t0, dt, fs, n, *sweep_end).clamp(s0, s1) } else { s0 };
                                let mut p = *ph;
                                let g_osc = *gain;
                                let mut g = g_hit;
                                // 1) Sweep segment
                                if s0 < s_sw {
                                    if !*f_init {
                                        *f_init = true;
                                        let ts = t0 + s0 as f64 * dt;
                                        *f_cur = if ts <= *at { *f0 } else { ramp_at(*f0, *f1, *at, *sweep_end, ts) };
                                    }
                                    let mut f = *f_cur;
                                    let fstep = *f_step;
                                    let dl = &mut dl_all[s0..s_sw];
                                    let dr = &mut dr_all[s0..s_sw];
                                    for i in 0..dl.len() {
                                        let s = s0 + i;
                                        let a = if s < s_end { let v = g; g *= amp_step; v } else { 1e-4 };
                                        let y = fast_sin_turns(p) * (g_osc * a);
                                        dl[i] += (y * gl_dry) as f32;
                                        dr[i] += (y * gr_dry) as f32;
                                        p += f * dt; if p >= 1. { p -= 1.; }
                                        f *= fstep;
                                    }
                                    *f_cur = f;
                                }
                                // 2) Constant-pitch quadrature segment (0 libm calls, 2x unrolled)
                                if s_sw < s1 {
                                    if !*rot_init {
                                        *rot_init = true;
                                        let (s_init, c_init) = fast_sincos_turns(p);
                                        *sn = s_init; *cs = c_init;
                                    }
                                    let (mut s_a, mut c_a) = (*sn, *cs);
                                    let (rc1, rs1) = (*rc, *rs);
                                    // 1-step NR renorm once per block keeps |z| = 1 to <1e-15
                                    let inv = 0.5 * (3.0 - fmadd(s_a, s_a, c_a * c_a));
                                    s_a *= inv; c_a *= inv;
                                    let s_mid = s_end.clamp(s_sw, s1);
                                    let gl_g = gl_dry * g_osc;
                                    let gr_g = gr_dry * g_osc;
                                    if s_sw < s_mid {
                                        let dl = &mut dl_all[s_sw..s_mid];
                                        let dr = &mut dr_all[s_sw..s_mid];
                                        let rc2 = fmadd(rc1, rc1, -rs1 * rs1);
                                        let rs2 = 2.0 * rc1 * rs1;
                                        let step2 = amp_step * amp_step;
                                        let mut s_b = fmadd(s_a, rc1, c_a * rs1);
                                        let mut c_b = fmadd(c_a, rc1, -s_a * rs1);
                                        let mut g0 = g;
                                        let mut g1 = g * amp_step;
                                        let mut i = 0;
                                        let len = dl.len();
                                        while i + 1 < len {
                                            let y0 = s_a * g0;
                                            let y1 = s_b * g1;
                                            dl[i] += (y0 * gl_g) as f32;
                                            dr[i] += (y0 * gr_g) as f32;
                                            dl[i + 1] += (y1 * gl_g) as f32;
                                            dr[i + 1] += (y1 * gr_g) as f32;
                                            let nsa = fmadd(s_a, rc2, c_a * rs2);
                                            let nca = fmadd(c_a, rc2, -s_a * rs2);
                                            let nsb = fmadd(s_b, rc2, c_b * rs2);
                                            let ncb = fmadd(c_b, rc2, -s_b * rs2);
                                            s_a = nsa; c_a = nca; s_b = nsb; c_b = ncb;
                                            g0 *= step2; g1 *= step2;
                                            i += 2;
                                        }
                                        if i < len {
                                            let y0 = s_a * g0;
                                            dl[i] += (y0 * gl_g) as f32;
                                            dr[i] += (y0 * gr_g) as f32;
                                            let nsa = fmadd(s_a, rc1, c_a * rs1);
                                            let nca = fmadd(c_a, rc1, -s_a * rs1);
                                            s_a = nsa; c_a = nca;
                                            g0 *= amp_step;
                                        }
                                        g = g0;
                                    }
                                    if s_mid < s1 {
                                        let dl = &mut dl_all[s_mid..s1];
                                        let dr = &mut dr_all[s_mid..s1];
                                        let gl_t = gl_g * 1e-4;
                                        let gr_t = gr_g * 1e-4;
                                        for i in 0..dl.len() {
                                            dl[i] += (s_a * gl_t) as f32;
                                            dr[i] += (s_a * gr_t) as f32;
                                            let nsa = fmadd(s_a, rc1, c_a * rs1);
                                            let nca = fmadd(c_a, rc1, -s_a * rs1);
                                            s_a = nsa; c_a = nca;
                                        }
                                    }
                                    *sn = s_a; *cs = c_a;
                                    p = (p + (*f1 * dt) * (s1 - s_sw) as f64).fract();
                                }
                                *ph = p;
                                h.amp_cur = g;
                                continue;
                            }
                        }
                        if s0_hit < s_end { h.amp_cur = g_hit * amp_step.powi((s_end - s0_hit) as i32); }
                        continue;
                    }
                    Src::Hiss { gain, at, stop, ramped: false, c, z, .. } => {
                        if t0 < *stop && t1 > *at {
                            let s0 = sample_at(t0, dt, fs, n, *at);
                            let s1 = sample_at(t0, dt, fs, n, *stop);
                            if s0 < s1 {
                                let [c0, c1, c2, c3, c4] = *c;
                                let [mut z0, mut z1, mut z2, mut z3] = *z;
                                let s_mid = s_end.clamp(s0, s1);
                                let mut g = g_hit;
                                let gl_g = gl_dry * *gain;
                                let gr_g = gr_dry * *gain;
                                if s0 < s_mid {
                                    let dl = &mut dl_all[s0..s_mid];
                                    let dr = &mut dr_all[s0..s_mid];
                                    for i in 0..dl.len() {
                                        let x = fmadd(rng.next(), 2., -1.);
                                        let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, x) * g;
                                        dl[i] += (y * gl_g) as f32;
                                        dr[i] += (y * gr_g) as f32;
                                        g *= amp_step;
                                    }
                                }
                                if s_mid < s1 {
                                    let dl = &mut dl_all[s_mid..s1];
                                    let dr = &mut dr_all[s_mid..s1];
                                    let gl_t = gl_g * 1e-4;
                                    let gr_t = gr_g * 1e-4;
                                    for i in 0..dl.len() {
                                        let x = fmadd(rng.next(), 2., -1.);
                                        let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, x);
                                        dl[i] += (y * gl_t) as f32;
                                        dr[i] += (y * gr_t) as f32;
                                    }
                                }
                                *z = [z0, z1, z2, z3];
                                h.amp_cur = g;
                                continue;
                            }
                        }
                        if s0_hit < s_end { h.amp_cur = g_hit * amp_step.powi((s_end - s0_hit) as i32); }
                        continue;
                    }
                    _ => {}
                }
            }

            // General multi-source / dark / send / tap path
            b[..n].fill(0.);
            let n_src = h.n_src as usize;
            for src in &mut h.src[..n_src] {
                match src {
                    Src::Off => {}
                    Src::Osc { wave, f0, f1, sweep_end, f_step, f_cur, f_init, rc, rs, sn, cs, rot_init, gain, at, stop, ph } => {
                        if t0 >= *stop || t1 <= *at { continue; }
                        let s0 = sample_at(t0, dt, fs, n, *at);
                        let s1 = sample_at(t0, dt, fs, n, *stop);
                        if s0 >= s1 { continue; }
                        let s_sw = if *sweep_end > *at { sample_at(t0, dt, fs, n, *sweep_end).clamp(s0, s1) } else { s0 };
                        let g = *gain;
                        let mut p = *ph;
                        if s0 < s_sw {
                            if !*f_init {
                                *f_init = true;
                                let ts = t0 + s0 as f64 * dt;
                                *f_cur = if ts <= *at { *f0 } else { ramp_at(*f0, *f1, *at, *sweep_end, ts) };
                            }
                            let mut f = *f_cur;
                            let step = *f_step;
                            let bs = &mut b[s0..s_sw];
                            match wave {
                                Wave::Sine => {
                                    for out in bs.iter_mut() {
                                        let inc = f * dt;
                                        *out = fmadd(fast_sin_turns(p), g, *out);
                                        p += inc; if p >= 1. { p -= 1.; }
                                        f *= step;
                                    }
                                }
                                Wave::Tri => {
                                    for out in bs.iter_mut() {
                                        let inc = f * dt;
                                        let y = if p < 0.25 { 4. * p } else if p < 0.75 { 2. - 4. * p } else { 4. * p - 4. };
                                        *out = fmadd(y, g, *out);
                                        p += inc; if p >= 1. { p -= 1.; }
                                        f *= step;
                                    }
                                }
                                Wave::Square => {
                                    let gs = g * SQUARE_NORM;
                                    for out in bs.iter_mut() {
                                        let inc = f * dt;
                                        let mut y = if p < 0.5 { 1. } else { -1. };
                                        y += blep(p, inc);
                                        let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
                                        y -= blep(q, inc);
                                        *out = fmadd(y, gs, *out);
                                        p += inc; if p >= 1. { p -= 1.; }
                                        f *= step;
                                    }
                                }
                            }
                            *f_cur = f;
                        }
                        if s_sw < s1 {
                            let inc = *f1 * dt;
                            let bs = &mut b[s_sw..s1];
                            match wave {
                                Wave::Sine => {
                                    if !*rot_init {
                                        *rot_init = true;
                                        let (s_init, c_init) = fast_sincos_turns(p);
                                        *sn = s_init; *cs = c_init;
                                    }
                                    let (mut s_a, mut c_a) = (*sn, *cs);
                                    let inv = 0.5 * (3.0 - fmadd(s_a, s_a, c_a * c_a));
                                    s_a *= inv; c_a *= inv;
                                    let (rc1, rs1) = (*rc, *rs);
                                    for out in bs.iter_mut() {
                                        *out = fmadd(s_a, g, *out);
                                        let nsa = fmadd(s_a, rc1, c_a * rs1);
                                        let nca = fmadd(c_a, rc1, -s_a * rs1);
                                        s_a = nsa; c_a = nca;
                                    }
                                    *sn = s_a; *cs = c_a;
                                    p = (p + inc * bs.len() as f64).fract();
                                }
                                Wave::Tri => {
                                    for out in bs.iter_mut() {
                                        let y = if p < 0.25 { 4. * p } else if p < 0.75 { 2. - 4. * p } else { 4. * p - 4. };
                                        *out = fmadd(y, g, *out);
                                        p += inc; if p >= 1. { p -= 1.; }
                                    }
                                }
                                Wave::Square => {
                                    let gs = g * SQUARE_NORM;
                                    for out in bs.iter_mut() {
                                        let mut y = if p < 0.5 { 1. } else { -1. };
                                        y += blep(p, inc);
                                        let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
                                        y -= blep(q, inc);
                                        *out = fmadd(y, gs, *out);
                                        p += inc; if p >= 1. { p -= 1.; }
                                    }
                                }
                            }
                        }
                        *ph = p;
                    }
                    Src::Hiss { gain, at, to, stop, ramped, g_step, g_cur, g_init, c, z } => {
                        if t0 >= *stop || t1 <= *at { continue; }
                        let s0 = sample_at(t0, dt, fs, n, *at);
                        let s1 = sample_at(t0, dt, fs, n, *stop);
                        if s0 >= s1 { continue; }
                        let [c0, c1, c2, c3, c4] = *c;
                        let [mut z0, mut z1, mut z2, mut z3] = *z;
                        if !*ramped {
                            let g = *gain;
                            for out in b[s0..s1].iter_mut() {
                                let x = fmadd(rng.next(), 2., -1.);
                                let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, x);
                                *out = fmadd(y, g, *out);
                            }
                        } else {
                            let s_to = sample_at(t0, dt, fs, n, *to).clamp(s0, s1);
                            if s0 < s_to {
                                if !*g_init {
                                    *g_init = true;
                                    let ts = t0 + s0 as f64 * dt;
                                    *g_cur = if ts <= *at { *gain } else { ramp_at(*gain, 1e-4, *at, *to, ts) };
                                }
                                let mut g = *g_cur;
                                let step = *g_step;
                                for out in b[s0..s_to].iter_mut() {
                                    let x = fmadd(rng.next(), 2., -1.);
                                    let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, x);
                                    *out = fmadd(y, g, *out);
                                    g *= step;
                                }
                                *g_cur = g;
                            }
                            for out in b[s_to..s1].iter_mut() {
                                let x = fmadd(rng.next(), 2., -1.);
                                let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, x);
                                *out = fmadd(y, 1e-4, *out);
                            }
                        }
                        *z = [z0, z1, z2, z3];
                    }
                }
            }
            if s0_hit > 0 { b[..s0_hit].fill(0.); }
            let mut g = g_hit;
            if let Some((c, z)) = &mut h.dark {
                let [c0, c1, c2, c3, c4] = *c;
                let [mut z0, mut z1, mut z2, mut z3] = *z;
                {
                    let bs = &mut b[s0_hit..s_end];
                    let dl = &mut dl_all[s0_hit..s_end];
                    let dr = &mut dr_all[s0_hit..s_end];
                    for i in 0..bs.len() {
                        let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, bs[i] * g);
                        bs[i] = y;
                        dl[i] += (y * gl_dry) as f32;
                        dr[i] += (y * gr_dry) as f32;
                        g *= amp_step;
                    }
                }
                {
                    let bs = &mut b[s_end..n];
                    let dl = &mut dl_all[s_end..n];
                    let dr = &mut dr_all[s_end..n];
                    for i in 0..bs.len() {
                        let y = bq_step(c0, c1, c2, c3, c4, &mut z0, &mut z1, &mut z2, &mut z3, bs[i] * 1e-4);
                        bs[i] = y;
                        dl[i] += (y * gl_dry) as f32;
                        dr[i] += (y * gr_dry) as f32;
                    }
                }
                *z = [z0, z1, z2, z3];
            } else {
                {
                    let bs = &mut b[s0_hit..s_end];
                    let dl = &mut dl_all[s0_hit..s_end];
                    let dr = &mut dr_all[s0_hit..s_end];
                    let step2 = amp_step * amp_step;
                    let mut g0 = g;
                    let mut g1 = g * amp_step;
                    let mut i = 0;
                    let len = bs.len();
                    while i + 1 < len {
                        let y0 = bs[i] * g0;
                        let y1 = bs[i + 1] * g1;
                        bs[i] = y0; bs[i + 1] = y1;
                        dl[i] += (y0 * gl_dry) as f32; dr[i] += (y0 * gr_dry) as f32;
                        dl[i + 1] += (y1 * gl_dry) as f32; dr[i + 1] += (y1 * gr_dry) as f32;
                        g0 *= step2; g1 *= step2;
                        i += 2;
                    }
                    if i < len {
                        let y0 = bs[i] * g0;
                        bs[i] = y0;
                        dl[i] += (y0 * gl_dry) as f32; dr[i] += (y0 * gr_dry) as f32;
                        g0 *= amp_step;
                    }
                    g = g0;
                }
                {
                    let bs = &mut b[s_end..n];
                    let dl = &mut dl_all[s_end..n];
                    let dr = &mut dr_all[s_end..n];
                    for i in 0..bs.len() {
                        let y = bs[i] * 1e-4;
                        bs[i] = y;
                        dl[i] += (y * gl_dry) as f32;
                        dr[i] += (y * gr_dry) as f32;
                    }
                }
            }
            h.amp_cur = g;
            aux.taps.add_mono(sd.tap, &b[..n], 0.5 * (h.gl + h.gr));
            if sd.any() {
                for k in 0..FIELD_SLOTS {
                    let a = sd.amt[k] as f64;
                    if a == 0. { continue; }
                    let (al, ar) = aux.take(k);
                    let (agl, agr) = (h.gl * a, h.gr * a);
                    let al = &mut al[..n];
                    let ar = &mut ar[..n];
                    for i in 0..n {
                        let y = b[i];
                        al[i] += (y * agl) as f32;
                        ar[i] += (y * agr) as f32;
                    }
                }
            }
        }
        self.rng = rng;
    }
}
