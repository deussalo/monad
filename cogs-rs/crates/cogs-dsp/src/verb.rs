//! The reverb (verb.js): a VintageVerb-style algorithmic reverb, for the room, for each synth's FX rack and for reverb
//! fields. After Sean Costello's Valhalla VintageVerb, in spirit: a predelay, an input low and high cut, an early
//! diffuser of allpasses whose blend sets the echo density, a swell of two long allpasses for the Attack, a tapped
//! early-reflection line, and a late ring of 4 or 6 stages (modulated allpass, allpass, delay, three-band decay) read by
//! Dattorro-style output taps. Each mode is a row of lengths, taps and a modulation recipe; each color is an era:
//! 1970s runs the tank at half the sample rate, band-limited, with noisy modulation; 1980s is full band with the noisy
//! modulation; now is full band and clean. All memory is allocated in `Verb::new`.

use crate::{fmadd, Rng};

/// Exact sin(pi * p) for p in [0, 1), 13th-order polynomial (<7e-10 error, zero LUT, zero libm).
#[inline(always)]
fn fast_sin_pi(p: f64) -> f64 {
    let u = if p > 0.5 { 1.0 - p } else { p };
    let x = PI * u;
    let x2 = x * x;
    let q = fmadd(1.0 / 6_227_020_800.0_f64, x2, -1.0 / 39_916_800.0);
    let q = fmadd(q, x2, 1.0 / 362_880.0);
    let q = fmadd(q, x2, -1.0 / 5_040.0);
    let q = fmadd(q, x2, 1.0 / 120.0);
    let q = fmadd(q, x2, -1.0 / 6.0);
    x * fmadd(q, x2, 1.0)
}
#[inline(always)]
unsafe fn mem_rd(mem: &[f32], oo: usize, kk: usize, idx: usize) -> f64 {
    *mem.get_unchecked(oo + (idx & kk)) as f64
}
#[inline(always)]
unsafe fn mem_wr(mem: &mut [f32], oo: usize, kk: usize, idx: usize, v: f64) {
    *mem.get_unchecked_mut(oo + (idx & kk)) = v as f32;
}
#[inline(always)]
unsafe fn mem_lerp(mem: &[f32], oo: usize, kk: usize, pos: f64) -> f64 {
    let i = pos as usize;
    let fr = pos - i as f64;
    let a = *mem.get_unchecked(oo + (i & kk)) as f64;
    let b = *mem.get_unchecked(oo + ((i + 1) & kk)) as f64;
    fmadd(b - a, fr, a)
}
#[cfg_attr(all(target_arch = "wasm32", target_feature = "simd128"), allow(dead_code))]
#[inline(always)]
unsafe fn mem_lerp_const(mem: &[f32], oo: usize, kk: usize, idx: usize, fr: f64) -> f64 {
    let a = *mem.get_unchecked(oo + (idx & kk)) as f64;
    let b = *mem.get_unchecked(oo + ((idx + 1) & kk)) as f64;
    fmadd(b - a, fr, a)
}
/// The early reflections of a whole block at once, after the block's e-lines are written: the taps are a pure FIR
/// of those lines (nothing feeds back into them), so reading them after the loop gives the very samples the loop would
/// have read, as long as no later write in the block lands on a tap (`max delay + m <= line length`, checked by the
/// caller). Eight samples at a time across time, two f64x2 lanes per four contiguous f32s, summed in the same tap order
/// with the same mul-then-add as the per-sample loop, so the result is bit-identical. `tout` holds the late part
/// (`add_late`) and gets `er * e_g` added in front of it, as `er * e_g + lr`.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn early_block(mem: &[f32], e_o: &[usize; 128], e_d: &[usize; 128], e_ga: &[f64; 128], n_e: usize, mk: usize, w0: usize, m: usize,
    e_g: f64, add_late: bool, tout_l: &mut [f64], tout_r: &mut [f64]) {
    use core::arch::wasm32::*;
    let n2 = n_e >> 1;
    let len = mk + 1;
    let e_g_v = f64x2_splat(e_g);
    #[inline(always)]
    unsafe fn acc8(mem: &[f32], o: usize, i: usize, mk: usize, len: usize, g: f64, acc: &mut [v128; 4]) {
        use core::arch::wasm32::*;
        let g_v = f64x2_splat(g);
        let s: [v128; 4] = if i + 8 <= len {
            let p = mem.as_ptr().add(o + i);
            let a = v128_load(p as *const v128);
            let b = v128_load(p.add(4) as *const v128);
            [f64x2_promote_low_f32x4(a), f64x2_promote_low_f32x4(i64x2_shuffle::<1, 1>(a, a)),
             f64x2_promote_low_f32x4(b), f64x2_promote_low_f32x4(i64x2_shuffle::<1, 1>(b, b))]
        } else {
            let r = |q: usize| *mem.get_unchecked(o + ((i + q) & mk)) as f64;
            [f64x2(r(0), r(1)), f64x2(r(2), r(3)), f64x2(r(4), r(5)), f64x2(r(6), r(7))]
        };
        for q in 0..4 { acc[q] = f64x2_add(acc[q], f64x2_mul(s[q], g_v)); }
    }
    let mut t = 0;
    while t + 8 <= m {
        let base = w0.wrapping_add(t);
        let mut al = [f64x2_splat(0.0); 4];
        let mut ar = [f64x2_splat(0.0); 4];
        for j in 0..n2 {
            acc8(mem, *e_o.get_unchecked(j), base.wrapping_sub(*e_d.get_unchecked(j)) & mk, mk, len, *e_ga.get_unchecked(j), &mut al);
        }
        for j in n2..n_e {
            acc8(mem, *e_o.get_unchecked(j), base.wrapping_sub(*e_d.get_unchecked(j)) & mk, mk, len, *e_ga.get_unchecked(j), &mut ar);
        }
        for q in 0..4 {
            let pl = tout_l.as_mut_ptr().add(t + 2 * q) as *mut v128;
            let pr = tout_r.as_mut_ptr().add(t + 2 * q) as *mut v128;
            let (ol, or) = (f64x2_mul(al[q], e_g_v), f64x2_mul(ar[q], e_g_v));
            if add_late {
                v128_store(pl, f64x2_add(ol, v128_load(pl as *const v128)));
                v128_store(pr, f64x2_add(or, v128_load(pr as *const v128)));
            } else {
                v128_store(pl, ol);
                v128_store(pr, or);
            }
        }
        t += 8;
    }
    while t < m {
        let base = w0.wrapping_add(t);
        let (mut el, mut er) = (0f64, 0f64);
        for j in 0..n2 { el = el + *mem.get_unchecked(*e_o.get_unchecked(j) + (base.wrapping_sub(*e_d.get_unchecked(j)) & mk)) as f64 * *e_ga.get_unchecked(j); }
        for j in n2..n_e { er = er + *mem.get_unchecked(*e_o.get_unchecked(j) + (base.wrapping_sub(*e_d.get_unchecked(j)) & mk)) as f64 * *e_ga.get_unchecked(j); }
        let (ol, or) = (el * e_g, er * e_g);
        if add_late { *tout_l.get_unchecked_mut(t) = ol + *tout_l.get_unchecked(t); *tout_r.get_unchecked_mut(t) = or + *tout_r.get_unchecked(t); }
        else { *tout_l.get_unchecked_mut(t) = ol; *tout_r.get_unchecked_mut(t) = or; }
        t += 1;
    }
}
use std::f64::consts::{PI, SQRT_2};

pub const VERB_MODES: [&str; 20] = ["concert hall", "bright hall", "plate", "room", "chamber", "random space", "chorus space", "ambience", "sanctuary",
    "dirty hall", "dirty plate", "smooth plate", "smooth room", "smooth random", "nonlin", "chaotic hall", "chaotic chamber", "chaotic neutral", "cathedral", "palace"];
pub const VERB_COLORS: [&str; 3] = ["1970s", "1980s", "now"];
/// [key, label, min, max, step]. Mode and color are indices into VERB_MODES and VERB_COLORS.
pub const VERB_DEFS: [(&str, &str, f64, f64, f64); 22] = [("mode", "mode", 0., 19., 1.), ("color", "color", 0., 2., 1.), ("wet", "wet", 0., 1.5, 0.001),
    ("predelay", "predelay ms", 0., 500., 1.), ("decay", "decay s", 0.2, 60., 0.01), ("size", "size", 0., 1., 0.01), ("attack", "attack", 0., 1., 0.01),
    ("early", "early diffusion", 0., 1., 0.01), ("late", "late diffusion", 0., 1., 0.01), ("modRate", "mod rate Hz", 0.05, 10., 0.01), ("modDepth", "mod depth", 0., 1., 0.01),
    ("highCut", "high cut Hz", 1000., 20000., 10.), ("lowCut", "low cut Hz", 10., 1000., 1.), ("bassMult", "bass mult", 0.25, 4., 0.01), ("bassXover", "bass xover Hz", 50., 2000., 1.),
    ("highShelf", "high shelf dB", -24., 0., 0.1), ("highFreq", "high freq Hz", 500., 16000., 10.), ("earlyLate", "early/late", 0., 1., 0.01), ("width", "width", 0., 1.5, 0.01),
    ("shimmer", "shimmer", 0., 1., 0.01), ("shimmerPitch", "shimmer st", -12., 24., 1.), ("freeze", "freeze", 0., 1., 1.)];
pub const VERB_N: usize = 22;
pub const V_MODE: usize = 0; pub const V_COLOR: usize = 1; pub const V_WET: usize = 2; pub const V_PREDELAY: usize = 3; pub const V_DECAY: usize = 4;
pub const V_SIZE: usize = 5; pub const V_ATTACK: usize = 6; pub const V_EARLY: usize = 7; pub const V_LATE: usize = 8; pub const V_MODRATE: usize = 9;
pub const V_MODDEPTH: usize = 10; pub const V_HIGHCUT: usize = 11; pub const V_LOWCUT: usize = 12; pub const V_BASSMULT: usize = 13; pub const V_BASSXOVER: usize = 14;
pub const V_HIGHSHELF: usize = 15; pub const V_HIGHFREQ: usize = 16; pub const V_EARLYLATE: usize = 17; pub const V_WIDTH: usize = 18; pub const V_SHIMMER: usize = 19;
pub const V_SHIMMERPITCH: usize = 20; pub const V_FREEZE: usize = 21;
pub const VERB_DEFAULT: [f64; VERB_N] = [0., 1., 0.3, 4., 2.2, 0.6, 0.2, 0.75, 0.7, 0.6, 0.5, 9000., 80., 1.2, 400., -4., 5000., 0.6, 1., 0., 12., 0.];

/// A reverb's knobs, by VERB_DEFS index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VerbParams(pub [f64; VERB_N]);
impl Default for VerbParams { fn default() -> Self { VerbParams(VERB_DEFAULT) } }
impl VerbParams {
    pub fn index(key: &str) -> Option<usize> { VERB_DEFS.iter().position(|d| d.0 == key) }
    pub fn get(&self, key: &str) -> Option<f64> { Self::index(key).map(|i| self.0[i]) }
    /// Set by key, clamped to its range (as a save is read). Unknown keys are ignored.
    pub fn set(&mut self, key: &str, x: f64) { if let Some(i) = Self::index(key) { if x.is_finite() { self.0[i] = x.clamp(VERB_DEFS[i].2, VERB_DEFS[i].3); } } }
    /// From a JSON object (a save's `space`, a preset): known keys over the defaults.
    pub fn from_json(j: &serde_json::Value) -> Self {
        let mut p = Self::default();
        if let Some(o) = j.as_object() { for (k, v) in o { p.set(k, crate::patch::js_num(v)); } }
        p
    }
}
/// Musical starting points: each sets a mode and color and the knobs that make it sit.
pub fn verb_preset(name: &str) -> Option<VerbParams> {
    // mode,color,predelay,decay,size,attack,early,late,modRate,modDepth,highCut,lowCut,bassMult,bassXover,highShelf,highFreq,earlyLate
    const P: [(&str, [f64; 17]); 15] = [
        ("big hall", [0., 1., 18., 3.4, 0.8, 0.35, 0.8, 0.75, 0.5, 0.55, 8000., 90., 1.1, 350., -6., 4500., 0.7]),
        ("bright hall", [1., 2., 12., 2.6, 0.7, 0.25, 0.8, 0.7, 0.8, 0.6, 14000., 120., 1., 400., -2., 7000., 0.65]),
        ("vocal plate", [2., 1., 24., 2., 0.55, 0.1, 0.85, 0.7, 0.7, 0.45, 11000., 180., 0.9, 500., -3., 6000., 0.8]),
        ("drum room", [3., 2., 0., 0.7, 0.35, 0., 0.9, 0.6, 0.4, 0.3, 10000., 100., 0.9, 300., -6., 4000., 0.45]),
        ("tight chamber", [4., 1., 6., 1.2, 0.4, 0.1, 0.9, 0.75, 0.6, 0.4, 9000., 90., 1., 400., -4., 5000., 0.55]),
        ("deep space", [5., 2., 30., 7., 0.9, 0.6, 0.8, 0.8, 0.3, 0.7, 7000., 70., 1.3, 300., -8., 3500., 0.85]),
        ("chorus space", [6., 2., 20., 5., 0.85, 0.5, 0.75, 0.75, 0.9, 0.75, 9000., 80., 1.2, 350., -6., 4500., 0.8]),
        ("ambience", [7., 2., 0., 0.5, 0.5, 0., 0.9, 0.6, 0.5, 0.3, 12000., 120., 0.8, 400., -3., 6000., 0.35]),
        ("sanctuary", [8., 2., 40., 9., 0.9, 0.7, 0.75, 0.85, 0.35, 0.6, 6500., 60., 1.4, 300., -9., 3000., 0.9]),
        ("smooth plate", [11., 2., 10., 2.4, 0.6, 0.15, 0.85, 0.8, 0.6, 0.5, 12000., 150., 1., 450., -3., 6000., 0.75]),
        ("smooth room", [12., 2., 4., 1., 0.45, 0.05, 0.9, 0.75, 0.5, 0.4, 10000., 100., 1., 400., -4., 5000., 0.5]),
        ("gated", [14., 1., 0., 1., 0.35, 0.5, 1., 0.7, 0.5, 0.2, 9000., 120., 1., 400., -3., 5000., 1.]),
        ("reverse", [14., 2., 0., 1., 0.6, 1., 1., 0.7, 0.5, 0.3, 9000., 120., 1., 400., -3., 5000., 1.]),
        ("tape hall", [15., 0., 20., 3., 0.75, 0.3, 0.8, 0.7, 0.7, 0.6, 8000., 90., 1.2, 350., -6., 4000., 0.7]),
        ("cathedral", [18., 2., 35., 12., 1., 0.6, 0.8, 0.85, 0.3, 0.5, 6000., 60., 1.5, 250., -10., 3000., 0.9]),
    ];
    const K: [usize; 17] = [V_MODE, V_COLOR, V_PREDELAY, V_DECAY, V_SIZE, V_ATTACK, V_EARLY, V_LATE, V_MODRATE, V_MODDEPTH, V_HIGHCUT, V_LOWCUT,
        V_BASSMULT, V_BASSXOVER, V_HIGHSHELF, V_HIGHFREQ, V_EARLYLATE];
    let (_, v) = P.iter().find(|p| p.0 == name)?;
    let mut p = VerbParams::default();
    for (i, k) in K.iter().enumerate() { p.0[*k] = v[i]; }
    Some(p)
}
pub const VERB_PRESET_NAMES: [&str; 15] = ["big hall", "bright hall", "vocal plate", "drum room", "tight chamber", "deep space", "chorus space", "ambience",
    "sanctuary", "smooth plate", "smooth room", "gated", "reverse", "tape hall", "cathedral"];

/// A mode. Lengths are ms at size 1 (size 0 is smin of that); d: ring delays, a1: the modulated allpasses, a2: the
/// second allpasses, ind: the early diffuser, er: [taps per side, span ms, level], md: weights of [sine chorus, random
/// walk on the allpasses, random delay, chaos], depth/dd: chorus and delay-randomisation depth, hi: the treble decay
/// against the decay knob, sat: saturation in the loop, att: built-in attack, diff: the ceiling of late diffusion.
#[derive(Clone, Copy)]
struct Algo { k: usize, d: [f64; 6], a1: [f64; 6], a2: [f64; 6], ind: [f64; 4], er: [f64; 3], md: [f64; 4], depth: f64, dd: f64, hi: f64, sat: f64,
    smin: f64, att: f64, diff: f64, gain: f64, nl: bool }
fn algos() -> &'static [Algo; 20] {
    static A: std::sync::OnceLock<[Algo; 20]> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let hall = Algo { k: 4, d: [137., 113., 127., 101., 0., 0.], a1: [29.3, 23.1, 26.7, 19.9, 0., 0.], a2: [47.3, 39.1, 53.7, 31.9, 0., 0.], ind: [4.77, 3.59, 12.73, 9.31],
            er: [12., 70., 0.5], md: [1., 0., 0., 0.], depth: 1., dd: 0., hi: 0.75, sat: 0., smin: 0.3, att: 0., diff: 0.7, gain: 1., nl: false };
        let plate = Algo { d: [149.6, 125., 141.7, 106.3, 0., 0.], a1: [22.6, 30.5, 24.9, 28.1, 0., 0.], a2: [60.5, 89.2, 53.3, 71.9, 0., 0.], er: [12., 30., 0.6],
            depth: 0.8, hi: 1., smin: 0.35, ..hall };
        let room = Algo { d: [53., 61., 47., 67., 0., 0.], a1: [11.3, 8.9, 13.1, 7.7, 0., 0.], a2: [17.3, 23.9, 13.7, 26.7, 0., 0.], ind: [3.1, 2.3, 5.7, 4.1], er: [14., 55., 1.],
            md: [0., 1., 0., 0.], depth: 0.6, hi: 0.6, smin: 0.25, diff: 0.6, ..hall };
        let chamber = Algo { d: [73., 89., 67., 81., 0., 0.], a1: [17.3, 13.9, 19.1, 11.3, 0., 0.], a2: [27.1, 33.9, 23.3, 29.7, 0., 0.], ind: [4.1, 3.3, 7.9, 6.1], er: [12., 35., 0.6],
            md: [1., 0.3, 0., 0.], depth: 0.8, hi: 0.85, ..hall };
        let space = Algo { k: 6, d: [131., 157., 113., 149., 121., 163.], a1: [29.1, 23.3, 37.7, 19.7, 31.3, 26.9], a2: [43.1, 59.3, 37.9, 51.7, 41.9, 62.3], ind: [5.3, 4.1, 14.3, 10.9],
            er: [16., 80., 0.6], md: [0., 0., 1., 0.], depth: 0.5, dd: 1., att: 0.25, ..hall };
        let scale = |o: Algo, f: f64, fa: f64| Algo { d: o.d.map(|x| x * f), a1: o.a1.map(|x| x * fa), ..o };
        let ambience = Algo { k: 4, d: [23., 29., 19., 31., 0., 0.], a1: [7.1, 5.3, 6.7, 4.3, 0., 0.], a2: [7.9, 11.3, 6.7, 9.1, 0., 0.], ind: [1.3, 1.9, 2.9, 3.7], er: [16., 28., 1.2],
            md: [1., 0., 0., 0.], depth: 0.4, dd: 0., hi: 0.8, sat: 0., smin: 0.3, att: 0., diff: 0.65, gain: 1., nl: false };
        let trim = [1., 1., 1.06, 0.8, 0.88, 1.5, 1.48, 0.62, 1.57, 1.03, 1.09, 1.05, 0.81, 1.45, 1.68, 1.01, 0.88, 1.06, 1.66, 1.67];
        let mut a = [hall,
            Algo { hi: 1., depth: 1.6, ..hall },
            plate, room, chamber, space,
            Algo { md: [1., 0., 0., 0.], depth: 1.2, dd: 0., ..space },
            ambience,
            Algo { md: [1., 0.3, 0.5, 0.], depth: 1.3, dd: 0.5, hi: 0.55, att: 0.45, smin: 0.35, er: [14., 100., 0.45], ..scale(space, 1.25, 1.) },
            Algo { md: [0., 1., 0., 0.], depth: 1.2, sat: 0.6, diff: 0.5, hi: 0.7, ..hall },
            Algo { md: [0., 0.4, 0., 0.], depth: 0.3, sat: 0.5, diff: 0.35, ..plate },
            Algo { md: [1., 0., 0.6, 0.], depth: 0.8, dd: 0.6, diff: 0.75, ind: [5.9, 4.3, 15.1, 11.3], ..plate },
            Algo { md: [1., 0., 0.6, 0.], dd: 0.6, diff: 0.7, er: [14., 55., 0.6], ..room },
            Algo { md: [0.5, 0., 1., 0.], diff: 0.75, ..space },
            Algo { nl: true, ind: [2.3, 3.7, 5.9, 8.9], er: [32., 500., 1.], smin: 0.12, ..room },
            Algo { md: [0., 0., 0., 1.], depth: 1., dd: 0.5, sat: 0.3, ..hall },
            Algo { md: [0., 0., 0., 1.], depth: 1., dd: 0.4, sat: 0.2, ..chamber },
            Algo { md: [0., 0., 0., 1.], depth: 0.8, dd: 0.6, hi: 1., diff: 0.75, ..plate },
            Algo { md: [1., 0., 0.4, 0.], depth: 1., dd: 0.4, hi: 0.6, att: 0.4, smin: 0.4, er: [14., 120., 0.45], ..scale(space, 1.6, 1.3) },
            Algo { md: [1., 0., 0.3, 0.], depth: 1.4, dd: 0.3, hi: 0.9, att: 0.35, smin: 0.4, er: [14., 140., 0.45], ..scale(space, 2., 1.) },
        ];
        for (i, x) in a.iter_mut().enumerate() { x.gain = trim[i]; }
        a
    })
}
const SWELL: [f64; 2] = [19.3, 31.7];
const IND0: [f64; 2] = [1.13, 1.71];
fn p2(n: usize) -> usize { let mut p = 1; while p < n { p <<= 1; } p }
fn js_round(x: f64) -> f64 { (x + 0.5).floor() }
/// A seeded generator, so a mode's taps are the same every time.
struct VRng(u64);
impl VRng { fn next(&mut self) -> f64 { self.0 = (self.0.wrapping_mul(1664525).wrapping_add(1013904223)) & 0xffff_ffff; self.0 as f64 / 4294967296. } }

const S: usize = 6;
pub struct Verb {
    fs: f64,
    off: Vec<i64>, mask: Vec<i64>,
    l_pre: [usize; 2], l_ind: [usize; 12], l_sw: [usize; 4], l_er: [usize; 2], l_a1: [usize; 6], l_a2: [usize; 6], l_d: [usize; 6],
    mem: Vec<f32>,
    /// something has been written to `mem` since it was last wiped (wiping it is the costly part of `clear`)
    dirty: bool,
    sh_size: usize, sh_buf: Vec<f32>,
    tin_l: Vec<f64>, tin_r: Vec<f64>, tout_l: Vec<f64>, tout_r: Vec<f64>,
    d_len: [f64; S], a1_len: [f64; S], a2_len: [f64; S], gl: [f64; S], gm: [f64; S], gh: [f64; S], lo: [f64; S], hp: [f64; S], o: [f64; S],
    mc: [f64; S], ms: [f64; S], rc: [f64; S], rs: [f64; S], r1: [f64; S], r2: [f64; S], tg: [f64; S], cnt: [f64; S], chaos: [f64; S],
    inj_l: [f64; S], inj_r: [f64; S], m_a: [f64; S], inj_k: [i64; S],
    e_o: [i64; 128], e_m: [i64; 128], e_d: [i64; 128], e_ga: [f64; 128], e_u: [f64; 128],
    t_o: [i64; 64], t_m: [i64; 64], t_d: [i64; 64], t_ga: [f64; 64], t_f: [f64; 64], t_line: [u8; 64], t_stage: [usize; 64],
    ind_d: [i64; 12], sw_d: [f64; 4], g_in: [f64; 6],
    pub target: [f64; VERB_N], pub cur: [f64; VERB_N],
    /// mean power of the last block's output, for idling
    pub energy: f64,
    /// blocks of silence the tail outlives its input by
    pub hold_blocks: usize,
    /// a mode or color change waits for the next block
    pub pending: bool,
    moving: bool,
    glide: f64, size_glide: f64, pre_glide: f64, glide_n: usize,
    w: i64, pw: i64, ph: u8, hold: [f64; 2], sh_w: i64, sh_p: f64, sh_lp: f64, sh_out: f64, dn: f64,
    fz: [f64; 6], bq: [[f64; 4]; 4], bqc: [f64; 5], in_gain: f64, fade: f64,
    algo: Algo, kk: usize, decim: usize, fs_t: f64, nl: bool, n_e: usize, n_t: usize, tap_norm: f64,
    blend: f64, att: f64, g_sw: f64, e_g: f64, l_g: f64, k_s: f64, k_r: f64, k_d: f64, chaotic: bool, d_a: f64, d_d: f64, rate: f64, ra: f64,
    g_l1: f64, g_l2: f64, a_lo: f64, a_hi: f64, sat: f64, a_lc: f64, a_hc: f64, pre_len: f64, shim: f64, sh_ratio: f64, sh_win: f64, sh_a: f64,
    rng: Rng,
}

impl Verb {
    pub fn new(fs: f64, params: &VerbParams) -> Self {
        let mut off = Vec::new(); let mut mask = Vec::new(); let mut total = 0usize;
        let mut alloc = |ms: f64| { let l = p2((ms * fs / 1000.).ceil() as usize + 8); off.push(total as i64); mask.push(l as i64 - 1); total += l; off.len() - 1 };
        let al = algos();
        let most = |f: &dyn Fn(&Algo) -> f64| al.iter().map(f).fold(f64::MIN, f64::max);
        let l_pre = [alloc(501.), alloc(501.)];
        let mut l_ind = [0; 12];
        for c in 0..2 { for j in 0..6 { l_ind[c * 6 + j] = alloc(if j < 2 { IND0[j] * 1.12 } else { most(&|a| a.ind[j - 2]) * 1.12 }); } }
        let mut l_sw = [0; 4];
        for c in 0..2 { for j in 0..2 { l_sw[c * 2 + j] = alloc(SWELL[j] * 1.12); } }
        let er = most(&|a| a.er[1]) * 1.02 + 2.;
        let l_er = [alloc(er), alloc(er)];
        let (mut l_a1, mut l_a2, mut l_d) = ([0; 6], [0; 6], [0; 6]);
        for i in 0..6 { l_a1[i] = alloc(most(&|a| a.a1[i]) + 3.5); l_a2[i] = alloc(most(&|a| a.a2[i]) + 1.); l_d[i] = alloc(most(&|a| a.d[i]) + 9.); }
        let sh_size = p2((fs * 0.2) as usize);
        const B: f64 = 128.;
        let mut v = Verb {
            fs, off, mask, l_pre, l_ind, l_sw, l_er, l_a1, l_a2, l_d, mem: vec![0.; total], dirty: false, sh_size, sh_buf: vec![0.; sh_size],
            tin_l: vec![0.; 128], tin_r: vec![0.; 128], tout_l: vec![0.; 128], tout_r: vec![0.; 128],
            d_len: [0.; S], a1_len: [0.; S], a2_len: [0.; S], gl: [0.; S], gm: [0.; S], gh: [0.; S], lo: [0.; S], hp: [0.; S], o: [0.; S],
            mc: [0.; S], ms: [0.; S], rc: [0.; S], rs: [0.; S], r1: [0.; S], r2: [0.; S], tg: [0.; S], cnt: [0.; S], chaos: [0.; S],
            inj_l: [0.; S], inj_r: [0.; S], m_a: [0.; S], inj_k: [0; S],
            e_o: [0; 128], e_m: [0; 128], e_d: [0; 128], e_ga: [0.; 128], e_u: [0.; 128],
            t_o: [0; 64], t_m: [0; 64], t_d: [0; 64], t_ga: [0.; 64], t_f: [0.; 64], t_line: [0; 64], t_stage: [0; 64],
            ind_d: [0; 12], sw_d: [0.; 4], g_in: [0.; 6], target: VERB_DEFAULT, cur: VERB_DEFAULT, energy: 0., hold_blocks: 8, pending: false, moving: false,
            glide: 1. - (-B / (fs * 0.05)).exp(), size_glide: 1. - (-B / (fs * 0.35)).exp(), pre_glide: 1. - (-B / (fs * 0.12)).exp(), glide_n: 128,
            w: 0x100000, pw: 0, ph: 0, hold: [0.; 2], sh_w: 0, sh_p: 0., sh_lp: 0., sh_out: 0., dn: 1e-18, fz: [0.; 6], bq: [[0.; 4]; 4], bqc: [0.; 5],
            in_gain: 1., fade: 1., algo: al[0], kk: 4, decim: 1, fs_t: fs, nl: false, n_e: 0, n_t: 0, tap_norm: 0.,
            blend: 0., att: 0., g_sw: 0., e_g: 0., l_g: 0., k_s: 0., k_r: 0., k_d: 0., chaotic: false, d_a: 0., d_d: 0., rate: 1., ra: 0.,
            g_l1: 0., g_l2: 0., a_lo: 0., a_hi: 0., sat: 0., a_lc: 0., a_hc: 0., pre_len: 0., shim: 0., sh_ratio: 1., sh_win: 1., sh_a: 0.,
            rng: Rng::new(0x9e3779b97f4a7c15 ^ fs as u64),
        };
        v.clear(params);
        v
    }
    /// Silence everything and take params at once, without a glide.
    #[cold]
    #[inline(never)]
    pub fn clear(&mut self, params: &VerbParams) {
        if self.dirty { self.mem.fill(0.); self.sh_buf.fill(0.); self.dirty = false; }
        self.target = params.0;
        for (i, d) in VERB_DEFS.iter().enumerate() { if !self.target[i].is_finite() { self.target[i] = VERB_DEFAULT[i]; } let _ = d; }
        self.target[V_MODE] = js_round(self.target[V_MODE].clamp(0., 19.));
        self.target[V_COLOR] = js_round(self.target[V_COLOR].clamp(0., 2.));
        self.cur = self.target;
        self.w = 0x100000; self.pw = 0; self.ph = 0; self.hold = [0.; 2]; self.sh_w = 0; self.sh_p = 0.; self.sh_lp = 0.; self.sh_out = 0.; self.dn = 1e-18; self.energy = 0.;
        self.fz = [0.; 6]; self.bq = [[0.; 4]; 4];
        self.in_gain = if self.cur[V_FREEZE] >= 0.5 { 0. } else { 1. }; self.fade = 1.; self.pending = false;
        self.lo = [0.; S]; self.hp = [0.; S]; self.o = [0.; S]; self.r1 = [0.; S]; self.r2 = [0.; S]; self.tg = [0.; S]; self.m_a = [0.; S];
        for i in 0..S { let ph = i as f64 * 2.399; self.mc[i] = ph.cos(); self.ms[i] = ph.sin(); self.chaos[i] = 0.13 + 0.11 * i as f64; self.cnt[i] = 0.; }
        self.build(); self.retune(true);
    }
    /// New params; continuous ones glide, mode and color crossfade through silence.
    pub fn set(&mut self, p: &VerbParams) { for i in 0..VERB_N { self.set_one(i, p.0[i]); } }
    pub fn set_one(&mut self, k: usize, x: f64) {
        if !x.is_finite() || k >= VERB_N { return; }
        if k == V_MODE || k == V_COLOR {
            let r = js_round(x.clamp(0., if k == V_MODE { 19. } else { 2. }));
            if r != self.target[k] { self.target[k] = r; self.pending = true; }
        } else if self.target[k] != x { self.target[k] = x; self.moving = true; }
    }
    /// The structure of the current mode and color: lengths, taps and how the input enters the ring.
    #[cold]
    #[inline(never)]
    fn build(&mut self) {
        let c = self.cur;
        let a = algos()[c[V_MODE] as usize];
        self.algo = a;
        let k = if a.nl { 0 } else { a.k };
        self.kk = k;
        let mut rnd = VRng(7919 * (c[V_MODE] as u64 + 1));
        self.decim = if c[V_COLOR] == 0. { 2 } else { 1 };
        self.fs_t = self.fs / self.decim as f64; self.nl = a.nl;
        // the 1970s band: 2-pole lowpasses before the decimation and after the hold
        let fc = 9500f64.min(self.fs * 0.2); let w = 2. * PI * fc / self.fs; let al = w.sin() / (2. * std::f64::consts::FRAC_1_SQRT_2); let cs = w.cos(); let a0 = 1. + al;
        self.bqc = [(1. - cs) / 2. / a0, (1. - cs) / a0, (1. - cs) / 2. / a0, -2. * cs / a0, (1. - al) / a0];
        // early taps: per side, times bunched later as a room's reflections thicken, gains falling, a third crossing over
        let n = a.er[0] as usize; let e = 2 * n; self.n_e = e;
        for j in 0..e {
            let side = if j < n { 0 } else { 1 }; let kk = j % n;
            let u = ((kk as f64 + 0.5 + 0.8 * (rnd.next() - 0.5)) / n as f64).powf(if a.nl { 1. } else { 0.75 });
            let src = if rnd.next() < (if a.nl { 0.5 } else { 0.3 }) { 1 - side } else { side };
            let sgn = if rnd.next() < 0.5 { -1. } else { 1. };
            self.e_u[j] = u.clamp(0.002, 1.); self.e_o[j] = self.off[self.l_er[src]]; self.e_m[j] = self.mask[self.l_er[src]]; self.e_ga[j] = sgn;
        }
        // late taps: two in each stage's delay (one near its head, so the ring speaks at once) and one in its second
        // allpass, per side, with alternating signs
        let tq = if k > 4 { 2 } else { 3 };
        let mut t = 0;
        for side in 0..2 { for i in 0..k { for q in (3 - tq)..3 {
            let sgn = if (i + q + side) & 1 == 1 { -1. } else { 1. };
            let line = if q < 2 { self.l_d[i] } else { self.l_a2[i] };
            self.t_line[t] = if q < 2 { 0 } else { 1 }; self.t_o[t] = self.off[line]; self.t_m[t] = self.mask[line];
            self.t_f[t] = if q == 0 { 0.02 + 0.16 * rnd.next() } else if q == 1 { if tq < 3 { 0.02 + 0.4 * rnd.next() } else { 0.3 + 0.65 * rnd.next() } } else { 0.05 + 0.45 * rnd.next() };
            self.t_stage[t] = i; self.t_ga[t] = sgn; t += 1;
        } } }
        self.n_t = t;
        self.tap_norm = if k > 0 { 1.6 / (t as f64 / 2.).sqrt() } else { 0. };
    }
    fn retune(&mut self, snap: bool) {
        if snap || self.moving {
            let mut moved = false;
            for k in 2..VERB_N {
                let t = self.target[k];
                if snap || k == V_FREEZE || k == V_SHIMMERPITCH { self.cur[k] = t; } else {
                    let g = if k == V_SIZE { self.size_glide } else if k == V_PREDELAY { self.pre_glide } else { self.glide };
                    self.cur[k] += (t - self.cur[k]) * g;
                    if (t - self.cur[k]).abs() <= 1e-6 * (1. + t.abs()) { self.cur[k] = t; }
                }
                if self.cur[k] != t { moved = true; }
            }
            self.moving = moved;
        } else { return; }
        let a = self.algo; let k = self.kk; let fs = self.fs; let fs_t = self.fs_t; let ms = fs_t / 1000.; let c = self.cur; let tau = 2. * PI;
        let sc = a.smin + (1. - a.smin) * c[V_SIZE].clamp(0., 1.);
        let frozen = c[V_FREEZE] >= 0.5; let tt = c[V_DECAY].max(0.05); let tl = tt * c[V_BASSMULT].max(0.1);
        let th = (tt * 1.2).min(tt * a.hi * 10f64.powf(c[V_HIGHSHELF].min(0.) / 20.));
        // a short decay shrinks a big space: a stage that lost more than 5 dB a pass would come round again as a repeat
        let mut ring = 0.; let mut stage = 0f64;
        for i in 0..k { stage = stage.max(a.d[i] + a.a1[i] + a.a2[i]); }
        let sc_r = if frozen { sc } else { sc.min(tt * 1000. / 12. / stage) };
        let rd = |x: f64| if frozen { js_round(x) } else { x };
        for i in 0..k {
            let d = rd((a.d[i] * sc_r * ms).max(4.)); let a1 = rd((a.a1[i] * sc_r * ms).max(2.)); let a2 = rd((a.a2[i] * sc_r * ms).max(2.));
            self.d_len[i] = d; self.a1_len[i] = a1; self.a2_len[i] = a2; ring += d + a1 + a2;
            let sec = (d + a1 + a2) / fs_t;
            self.gm[i] = if frozen { 1. } else { 10f64.powf(-3. * sec / tt) }; self.gl[i] = if frozen { 1. } else { 10f64.powf(-3. * sec / tl) };
            self.gh[i] = if frozen { 1. } else { 10f64.powf(-3. * sec / th) };
        }
        for j in 0..self.n_t { let i = self.t_stage[j]; let l = if self.t_line[j] == 1 { self.a2_len[i] } else { self.d_len[i] }; self.t_d[j] = (js_round(self.t_f[j] * l) as i64).max(1); }
        // early: the diffuser (lengths fixed, so a size change never sweeps the onset), the swell and the reflection taps
        for side in 0..2 { for j in 0..6 {
            self.ind_d[side * 6 + j] = (js_round((if j < 2 { IND0[j] } else { a.ind[j - 2] }) * (if side == 1 { 1.11 } else { 1. }) * ms) as i64).max(1);
        } }
        let ge = 0.5 + 0.25 * c[V_EARLY].clamp(0., 1.);
        self.g_in = [0.6, 0.6, ge, ge, ge * 0.83, ge * 0.83];
        self.blend = (c[V_EARLY].max(0.) * 1.6).min(1.);
        let att = (c[V_ATTACK] + a.att * (1. - c[V_ATTACK])).clamp(0., 1.); self.att = att; self.g_sw = 0.7 * att;
        for side in 0..2 { for j in 0..2 { self.sw_d[side * 2 + j] = (SWELL[j] * (if side == 1 { 1.11 } else { 1. }) * sc * ms).max(1.); } }
        let span = a.er[1] * (if a.nl { 0.12 + 0.88 * c[V_SIZE].clamp(0., 1.) } else { sc }) * ms;
        let mut er_max = 0i64;
        let nl = self.nl; let shape = c[V_ATTACK] * 2. - 1.;
        // nonlin: attack bends the gate from a cut-off decay (0) through flat (.5) to a reverse swell (1)
        let env = |u: f64| if nl { (if shape < 0. { shape * 4. * u } else { -shape * 4. * (1. - u) }).exp() } else { (-2.3 * u).exp() };
        // the taps' energy is held level, so a gate of any shape and length sounds as loud
        let mut sum = 0.; for j in 0..self.n_e { sum += env(self.e_u[j]).powi(2); }
        let norm = if nl { 0.73 / (sum / 2.).sqrt() } else { 1. / (self.n_e as f64 / 2.).sqrt() };
        for j in 0..self.n_e {
            let d = (js_round(self.e_u[j] * span) as i64).max(1); self.e_d[j] = d; er_max = er_max.max(d);
            self.e_ga[j] = self.e_ga[j].signum() * env(self.e_u[j]) * norm;
        }
        // inject: the first stage takes the left, the middle stage the right; a fast attack also feeds the other stages
        for i in 0..k {
            let h = k >> 1; let spread = (1. - att) * 0.7; let s = if i & 2 != 0 { -1. } else { 1. }; let odd = i & 1 == 1;
            self.inj_l[i] = if i == 0 || i == h { 0. } else { spread * s * if odd { 0.35 } else { 0.9 } };
            self.inj_r[i] = if i == 0 || i == h { 0. } else { spread * s * (if odd { 0.9 } else { 0.35 }) * if i > h { -1. } else { 1. } };
            self.inj_k[i] = js_round(self.d_len[i] * (0.2 + 0.6 * ((i as f64 * 0.618034) % 1.))) as i64 - js_round(self.d_len[i]) as i64;
        }
        // early/late balance: each full at the middle
        let el = c[V_EARLYLATE].clamp(0., 1.);
        let cg = a.gain * if self.decim > 1 { 1.27 } else { 1. };
        self.e_g = ((2. * (1. - el)).min(1.) * a.er[2] * (1. - 0.75 * att) * (if nl { 0. } else { 1. }) + if nl { 1. } else { 0. }) * cg;
        self.l_g = if nl { 0. } else { (2. * el).min(1.) * self.tap_norm * cg };
        // modulation: [sine, random walk, random delay, chaos]; the old colors add the noisy walk
        let m = a.md; let dep = c[V_MODDEPTH].clamp(0., 1.); let noisy = if c[V_COLOR] < 2. { 0.5 } else { 0. };
        self.k_s = m[0]; self.k_r = m[1] + m[3] + noisy; self.k_d = (m[2] + m[3] * 0.5) * a.dd; self.chaotic = m[3] > 0.;
        self.d_a = if frozen { 0. } else { dep * a.depth * 0.0009 * fs_t }; self.d_d = if frozen { 0. } else { dep * 0.0025 * fs_t };
        for i in 0..k { self.d_a = self.d_a.min(self.a1_len[i] - 1.5); }
        let rate = c[V_MODRATE].max(0.01); self.rate = rate;
        for i in 0..k { let w = tau * rate * (0.8 + 0.4 * i as f64 / (k.max(2) - 1) as f64) / fs_t; self.rc[i] = w.cos(); self.rs[i] = w.sin(); }
        self.ra = 1. - (-tau * rate * (if self.chaotic { 3. } else { 1.2 }) / fs_t).exp();
        self.g_l1 = c[V_LATE].clamp(0., 1.) * a.diff; self.g_l2 = self.g_l1 * 0.72;
        self.a_lo = 1. - (-tau * c[V_BASSXOVER].min(fs_t * 0.45) / fs_t).exp(); self.a_hi = 1. - (-tau * c[V_HIGHFREQ].min(fs_t * 0.45) / fs_t).exp();
        self.sat = a.sat;
        self.a_lc = 1. - (-tau * c[V_LOWCUT].min(fs * 0.45) / fs).exp(); self.a_hc = 1. - (-tau * c[V_HIGHCUT].min(fs * 0.45) / fs).exp();
        self.pre_len = c[V_PREDELAY].clamp(0., 500.) * fs / 1000.;
        self.shim = if frozen { 0. } else { (c[V_SHIMMER].max(0.) * 0.6).min(0.6) }; self.sh_ratio = 2f64.powf(c[V_SHIMMERPITCH] / 12.); self.sh_win = js_round(fs_t * 0.07);
        self.sh_a = 1. - (-tau * 6000f64.min(fs_t * 0.4) / fs_t).exp();
        // the tail outlives its input by the predelay, the early taps, the swell and one pass of the ring
        self.hold_blocks = ((self.pre_len + self.decim as f64 * (er_max as f64 + ring + self.sw_d[2] + self.sw_d[3] + 40.)) / 128.).ceil() as usize + 2;
    }
    /// in: the dry block. Adds only the wet signal, scaled by wet, into out. n ≤ 128.
    pub fn process(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32], n: usize) {
        let switching = self.pending;
        self.dirty = true;
        // the glides are per block of 128; a shorter block glides that much less
        if n != self.glide_n { let b = n as f64; let fs = self.fs; self.glide_n = n;
            self.glide = 1. - (-b / (fs * 0.05)).exp(); self.size_glide = 1. - (-b / (fs * 0.35)).exp(); self.pre_glide = 1. - (-b / (fs * 0.12)).exp(); }
        self.retune(false);
        let c = self.cur; let decim = self.decim;
        let (p_l, p_r, p_m) = (self.off[self.l_pre[0]] as usize, self.off[self.l_pre[1]] as usize, self.mask[self.l_pre[0]] as usize);
        let pre = self.pre_len; let (a_lc, a_hc) = (self.a_lc, self.a_hc);
        let ph0 = self.ph; let mut pw = self.pw; let [mut lc_l, mut lc_r, mut h1_l, mut h1_r, mut h2_l, mut h2_r] = self.fz;
        let mut m = 0usize; let mut ph = self.ph;
        let ig = self.in_gain; let ig_t = if c[V_FREEZE] >= 0.5 { 0. } else { 1. }; let ig_s = (ig_t - ig) / n as f64; let mut g = ig;
        let [b0, b1, b2, a1, a2] = self.bqc;
        let in_l = &in_l[..n]; let in_r = &in_r[..n];
        let out_l = &mut out_l[..n]; let out_r = &mut out_r[..n];
        assert!(n <= self.tin_l.len() && n <= self.tout_l.len());
        assert!(p_l + p_m < self.mem.len() && p_r + p_m < self.mem.len());
        let mem = &mut self.mem;
        if decim == 1 {
            let pre_i = if pre < 1. { 0 } else { pre.ceil() as usize };
            let pre_fr = if pre < 1. { 0. } else { pre_i as f64 - pre };
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            unsafe {
                use core::arch::wasm32::*;
                let a_lc_v = f64x2_splat(a_lc);
                let a_hc_v = f64x2_splat(a_hc);
                let fr_v = f64x2_splat(pre_fr);
                let mut lc_v = f64x2(lc_l, lc_r);
                let mut h1_v = f64x2(h1_l, h1_r);
                let mut h2_v = f64x2(h2_l, h2_r);
                let has_pre = pre >= 1.;
                for s in 0..n {
                    let wi = (pw as usize) & p_m;
                    let (il, ir) = (*in_l.get_unchecked(s), *in_r.get_unchecked(s));
                    *mem.get_unchecked_mut(p_l + wi) = il;
                    *mem.get_unchecked_mut(p_r + wi) = ir;
                    let x_v = if !has_pre {
                        f64x2(il as f64, ir as f64)
                    } else {
                        let base = (pw as usize).wrapping_sub(pre_i);
                        let i0 = base & p_m;
                        let i1 = base.wrapping_add(1) & p_m;
                        let v0 = f64x2(*mem.get_unchecked(p_l + i0) as f64, *mem.get_unchecked(p_r + i0) as f64);
                        let v1 = f64x2(*mem.get_unchecked(p_l + i1) as f64, *mem.get_unchecked(p_r + i1) as f64);
                        f64x2_add(v0, f64x2_mul(f64x2_sub(v1, v0), fr_v))
                    };
                    pw = (pw + 1) & 0x3fffffff; g += ig_s;
                    lc_v = f64x2_add(lc_v, f64x2_mul(a_lc_v, f64x2_sub(x_v, lc_v)));
                    let x_v = f64x2_mul(f64x2_sub(x_v, lc_v), f64x2_splat(g));
                    h1_v = f64x2_add(h1_v, f64x2_mul(a_hc_v, f64x2_sub(x_v, h1_v)));
                    h2_v = f64x2_add(h2_v, f64x2_mul(a_hc_v, f64x2_sub(h1_v, h2_v)));
                    *self.tin_l.get_unchecked_mut(s) = f64x2_extract_lane::<0>(h2_v);
                    *self.tin_r.get_unchecked_mut(s) = f64x2_extract_lane::<1>(h2_v);
                }
                lc_l = f64x2_extract_lane::<0>(lc_v); lc_r = f64x2_extract_lane::<1>(lc_v);
                h1_l = f64x2_extract_lane::<0>(h1_v); h1_r = f64x2_extract_lane::<1>(h1_v);
                h2_l = f64x2_extract_lane::<0>(h2_v); h2_r = f64x2_extract_lane::<1>(h2_v);
            }
            #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
            if pre < 1. {
                for s in 0..n {
                    let wi = (pw as usize) & p_m;
                    let (il, ir) = (in_l[s], in_r[s]);
                    unsafe { *mem.get_unchecked_mut(p_l + wi) = il; *mem.get_unchecked_mut(p_r + wi) = ir; }
                    pw = (pw + 1) & 0x3fffffff; g += ig_s;
                    let (mut xl, mut xr) = (il as f64, ir as f64);
                    lc_l = fmadd(a_lc, xl - lc_l, lc_l); lc_r = fmadd(a_lc, xr - lc_r, lc_r);
                    xl = (xl - lc_l) * g; xr = (xr - lc_r) * g;
                    h1_l = fmadd(a_hc, xl - h1_l, h1_l); h1_r = fmadd(a_hc, xr - h1_r, h1_r);
                    h2_l = fmadd(a_hc, h1_l - h2_l, h2_l); h2_r = fmadd(a_hc, h1_r - h2_r, h2_r);
                    self.tin_l[s] = h2_l; self.tin_r[s] = h2_r;
                }
            } else {
                for s in 0..n {
                    let wi = (pw as usize) & p_m;
                    let (il, ir) = (in_l[s], in_r[s]);
                    unsafe { *mem.get_unchecked_mut(p_l + wi) = il; *mem.get_unchecked_mut(p_r + wi) = ir; }
                    let base = (pw as usize).wrapping_sub(pre_i);
                    let (i0, i1) = (base & p_m, base.wrapping_add(1) & p_m);
                    let (l0, l1, r0, r1) = unsafe { (
                        *mem.get_unchecked(p_l + i0) as f64, *mem.get_unchecked(p_l + i1) as f64,
                        *mem.get_unchecked(p_r + i0) as f64, *mem.get_unchecked(p_r + i1) as f64,
                    ) };
                    let (mut xl, mut xr) = (fmadd(l1 - l0, pre_fr, l0), fmadd(r1 - r0, pre_fr, r0));
                    pw = (pw + 1) & 0x3fffffff; g += ig_s;
                    lc_l = fmadd(a_lc, xl - lc_l, lc_l); lc_r = fmadd(a_lc, xr - lc_r, lc_r);
                    xl = (xl - lc_l) * g; xr = (xr - lc_r) * g;
                    h1_l = fmadd(a_hc, xl - h1_l, h1_l); h1_r = fmadd(a_hc, xr - h1_r, h1_r);
                    h2_l = fmadd(a_hc, h1_l - h2_l, h2_l); h2_r = fmadd(a_hc, h1_r - h2_r, h2_r);
                    self.tin_l[s] = h2_l; self.tin_r[s] = h2_r;
                }
            }
            m = n;
        } else {
            let mut zl = self.bq[0]; let mut zr = self.bq[1];
            for s in 0..n {
                let wi = (pw as usize) & p_m;
                let (il, ir) = (in_l[s], in_r[s]);
                unsafe { *mem.get_unchecked_mut(p_l + wi) = il; *mem.get_unchecked_mut(p_r + wi) = ir; }
                let (mut xl, mut xr);
                if pre < 1. { xl = il as f64; xr = ir as f64; } else {
                    let pos = pw as f64 - pre; let i = pos.floor() as i64; let fr = pos - i as f64;
                    let (i0, i1) = ((i as usize) & p_m, ((i + 1) as usize) & p_m);
                    let (l0, l1, r0, r1) = unsafe { (
                        *mem.get_unchecked(p_l + i0) as f64, *mem.get_unchecked(p_l + i1) as f64,
                        *mem.get_unchecked(p_r + i0) as f64, *mem.get_unchecked(p_r + i1) as f64,
                    ) };
                    xl = fmadd(l1 - l0, fr, l0); xr = fmadd(r1 - r0, fr, r0);
                }
                pw = (pw + 1) & 0x3fffffff; g += ig_s;
                lc_l = fmadd(a_lc, xl - lc_l, lc_l); lc_r = fmadd(a_lc, xr - lc_r, lc_r);
                xl = (xl - lc_l) * g; xr = (xr - lc_r) * g;
                h1_l = fmadd(a_hc, xl - h1_l, h1_l); h1_r = fmadd(a_hc, xr - h1_r, h1_r);
                h2_l = fmadd(a_hc, h1_l - h2_l, h2_l); h2_r = fmadd(a_hc, h1_r - h2_r, h2_r);
                xl = h2_l; xr = h2_r;
                let yl = fmadd(-a1, zl[2], fmadd(b0, xl, fmadd(b1, zl[0], fmadd(b2, zl[1], -a2 * zl[3]))));
                zl[1] = zl[0]; zl[0] = xl; zl[3] = zl[2]; zl[2] = yl;
                let yr = fmadd(-a1, zr[2], fmadd(b0, xr, fmadd(b1, zr[0], fmadd(b2, zr[1], -a2 * zr[3]))));
                zr[1] = zr[0]; zr[0] = xr; zr[3] = zr[2]; zr[2] = yr;
                ph ^= 1; if ph == 1 { self.tin_l[m] = yl; self.tin_r[m] = yr; m += 1; }
            }
            self.bq[0] = zl; self.bq[1] = zr;
        }
        self.in_gain = ig_t; self.pw = pw; self.fz = [lc_l, lc_r, h1_l, h1_r, h2_l, h2_r];
        self.tank(m);
        // back to the full rate (the 1970s hold and lowpass), width, the switch fade, wet
        let wet = c[V_WET]; let wd = c[V_WIDTH];
        let mut e = 0.; let mut fade = self.fade; let f_step = if switching { -1. / n as f64 } else if fade < 1. { 1. / n as f64 } else { 0. };
        let w_pos = 0.5 * (1. + wd); let w_neg = 0.5 * (1. - wd);
        if decim == 1 {
            let tout_l = &self.tout_l[..n]; let tout_r = &self.tout_r[..n];
            if f_step == 0. {
                let k = wet * fade;
                for s in 0..n {
                    let (tl, tr) = (tout_l[s], tout_r[s]);
                    let l = fmadd(tl, w_pos, tr * w_neg);
                    let r = fmadd(tr, w_pos, tl * w_neg);
                    e = fmadd(l, l, fmadd(r, r, e));
                    out_l[s] += (l * k) as f32; out_r[s] += (r * k) as f32;
                }
            } else {
                for s in 0..n {
                    let (tl, tr) = (tout_l[s], tout_r[s]);
                    let l = fmadd(tl, w_pos, tr * w_neg);
                    let r = fmadd(tr, w_pos, tl * w_neg);
                    e = fmadd(l, l, fmadd(r, r, e));
                    fade = (fade + f_step).clamp(0., 1.); let k = wet * fade;
                    out_l[s] += (l * k) as f32; out_r[s] += (r * k) as f32;
                }
            }
        } else {
            let mut t = 0usize; let (mut hl, mut hr) = (self.hold[0], self.hold[1]); ph = ph0;
            let mut yl = self.bq[2]; let mut yr = self.bq[3];
            for s in 0..n {
                ph ^= 1;
                let (l0, r0) = if ph == 1 {
                    let (nl, nr) = (self.tout_l[t], self.tout_r[t]); t += 1;
                    let res = (0.5 * (hl + nl), 0.5 * (hr + nr)); hl = nl; hr = nr; res
                } else { (hl, hr) };
                let ol = fmadd(-a1, yl[2], fmadd(b0, l0, fmadd(b1, yl[0], fmadd(b2, yl[1], -a2 * yl[3]))));
                yl[1] = yl[0]; yl[0] = l0; yl[3] = yl[2]; yl[2] = ol;
                let or = fmadd(-a1, yr[2], fmadd(b0, r0, fmadd(b1, yr[0], fmadd(b2, yr[1], -a2 * yr[3]))));
                yr[1] = yr[0]; yr[0] = r0; yr[3] = yr[2]; yr[2] = or;
                let l = fmadd(ol, w_pos, or * w_neg);
                let r = fmadd(or, w_pos, ol * w_neg);
                e = fmadd(l, l, fmadd(r, r, e));
                fade = (fade + f_step).clamp(0., 1.); let k = wet * fade;
                out_l[s] += (l * k) as f32; out_r[s] += (r * k) as f32;
            }
            self.bq[2] = yl; self.bq[3] = yr;
            self.hold = [hl, hr];
        }
        self.ph = ph; self.fade = fade;
        self.energy = e / n as f64;
        // a new mode or color: the old tail has faded out over this block; rebuild in silence and fade in on the next
        if switching {
            self.pending = false; self.cur[V_MODE] = self.target[V_MODE]; self.cur[V_COLOR] = self.target[V_COLOR];
            let keep = self.target;
            self.mem.fill(0.); self.sh_buf.fill(0.);
            self.lo = [0.; S]; self.hp = [0.; S]; self.o = [0.; S]; self.r1 = [0.; S]; self.r2 = [0.; S]; self.m_a = [0.; S];
            self.bq = [[0.; 4]; 4]; self.hold = [0.; 2]; self.sh_lp = 0.; self.sh_out = 0.;
            self.build(); self.target = keep; self.retune(true); self.fade = 0.;
        }
    }
    #[inline(never)]
    fn tank(&mut self, m: usize) {
        let k = self.kk;
        let mem_len = self.mem.len();
        assert!(m <= self.tin_l.len() && m <= self.tout_l.len() && k <= S && self.n_e <= 128 && self.n_t <= 64);
        let (e_ol, e_or, e_mk) = (self.off[self.l_er[0]] as usize, self.off[self.l_er[1]] as usize, self.mask[self.l_er[0]] as usize);
        assert!(e_ol + e_mk < mem_len && e_or + e_mk < mem_len);
        let n_e = self.n_e; let n_e2 = n_e >> 1; let (e_g, l_g) = (self.e_g, self.l_g);
        let n_t = self.n_t; let n_t2 = n_t >> 1; let hk = k >> 1;
        let i_o: [usize; 12] = std::array::from_fn(|j| self.off[self.l_ind[j]] as usize);
        let i_m: [usize; 12] = std::array::from_fn(|j| self.mask[self.l_ind[j]] as usize);
        let s_o: [usize; 4] = std::array::from_fn(|j| self.off[self.l_sw[j]] as usize);
        let s_m: [usize; 4] = std::array::from_fn(|j| self.mask[self.l_sw[j]] as usize);
        let a1_o: [usize; 6] = std::array::from_fn(|j| self.off[self.l_a1[j]] as usize);
        let a1_m: [usize; 6] = std::array::from_fn(|j| self.mask[self.l_a1[j]] as usize);
        let a2_o: [usize; 6] = std::array::from_fn(|j| self.off[self.l_a2[j]] as usize);
        let a2_m: [usize; 6] = std::array::from_fn(|j| self.mask[self.l_a2[j]] as usize);
        let d_o: [usize; 6] = std::array::from_fn(|j| self.off[self.l_d[j]] as usize);
        let d_m: [usize; 6] = std::array::from_fn(|j| self.mask[self.l_d[j]] as usize);
        // Validate every delay-line region once per block so the inner loop needs zero bounds checks.
        for j in 0..12 { assert!(i_o[j] + i_m[j] < mem_len); }
        for j in 0..4 { assert!(s_o[j] + s_m[j] < mem_len); }
        for i in 0..k {
            assert!(a1_o[i] + a1_m[i] < mem_len && a2_o[i] + a2_m[i] < mem_len && d_o[i] + d_m[i] < mem_len);
        }
        let mut e_o_u = [0usize; 128]; let mut e_d_u = [0usize; 128];
        for j in 0..n_e {
            let oo = self.e_o[j] as usize;
            assert!(oo + e_mk < mem_len);
            e_o_u[j] = oo; e_d_u[j] = self.e_d[j] as usize;
        }
        // the early taps can wait for the end of the block when no write in it can land on one (see early_block)
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        let defer_er = n_e > 0 && e_d_u[..n_e].iter().all(|&d| d >= 1 && d + m <= e_mk + 1);
        let mut t_o_u = [0usize; 64]; let mut t_m_u = [0usize; 64]; let mut t_d_u = [0usize; 64];
        for j in 0..n_t {
            let oo = self.t_o[j] as usize; let mk = self.t_m[j] as usize;
            assert!(oo + mk < mem_len);
            t_o_u[j] = oo; t_m_u[j] = mk; t_d_u[j] = self.t_d[j] as usize;
        }
        let ind_d: [usize; 12] = std::array::from_fn(|j| self.ind_d[j] as usize);
        let g_in = self.g_in; let sw_d = self.sw_d;
        let d_len = self.d_len; let a1_len = self.a1_len; let a2_len = self.a2_len;
        let gl = self.gl; let gm = self.gm; let gh = self.gh;
        let rc = self.rc; let rs = self.rs;
        let inj_l = self.inj_l; let inj_r = self.inj_r;
        let inj_k: [usize; S] = std::array::from_fn(|i| self.inj_k[i] as usize);
        let kn = 1. / (self.k_s + self.k_r).max(1.); let (k_s, k_r, k_d) = (self.k_s * kn, self.k_r * kn, self.k_d);
        let (d_a, d_d, ra, chaotic) = (self.d_a, self.d_d, self.ra, self.chaotic);
        let dd_kd = d_d * k_d;
        let period = self.fs_t / (self.rate * if chaotic { 3. } else { 2. });
        let (g1, g2, a_lo, a_hi, sat, shim) = (-self.g_l1, self.g_l2, self.a_lo, self.a_hi, self.sat, self.shim);
        let (blend, att, g_sw) = (self.blend, self.att, self.g_sw);
        // Precompute integer+fractional parts for all block-constant fractional delays (zero per-sample floor/cast).
        let sw_i: [usize; 4] = std::array::from_fn(|j| sw_d[j].ceil() as usize);
        let sw_f: [f64; 4] = std::array::from_fn(|j| sw_i[j] as f64 - sw_d[j]);
        let a2_i: [usize; 6] = std::array::from_fn(|i| a2_len[i].ceil() as usize);
        let a2_f: [f64; 6] = std::array::from_fn(|i| a2_i[i] as f64 - a2_len[i]);
        let d_i: [usize; 6] = std::array::from_fn(|i| d_len[i].ceil() as usize);
        let d_f: [f64; 6] = std::array::from_fn(|i| d_i[i] as f64 - d_len[i]);
        let const_d = dd_kd == 0.;
        let mut w = self.w as usize; let mut dn = self.dn;
        let mut rng = self.rng.clone();
        let mut mc = self.mc; let mut ms = self.ms;
        let mut cnt = self.cnt; let mut chaos = self.chaos; let mut tg = self.tg;
        let mut r1 = self.r1; let mut r2 = self.r2; let mut m_a = self.m_a;
        let mut lo = self.lo; let mut hp = self.hp; let mut o = self.o;
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::*;
            let blend_v = f64x2_splat(blend);
            let att_v = f64x2_splat(att);
            let g_sw_v = f64x2_splat(g_sw);
            let neg_g_sw_v = f64x2_splat(-g_sw);
            let e_g_v = f64x2_splat(e_g);
            let l_g_v = f64x2_splat(l_g);
            let ra_v = f64x2_splat(ra);
            let a_lo_v = f64x2_splat(a_lo);
            let a_hi_v = f64x2_splat(a_hi);
            let d_a_v = f64x2_splat(d_a);
            let k_s_v = f64x2_splat(k_s);
            let k_r_v = f64x2_splat(k_r);
            let one_v = f64x2_splat(1.0);
            let sat_v = f64x2_splat(sat);
            let g1_v = f64x2_splat(g1);
            let neg_g1_v = f64x2_splat(-g1);
            let g2_v = f64x2_splat(g2);
            let neg_g2_v = f64x2_splat(-g2);
            let pairs = k >> 1;
            let sw_f_v = [f64x2(sw_f[0], sw_f[2]), f64x2(sw_f[1], sw_f[3])];
            let w0 = w;
            for t in 0..m {
                unsafe {
                    let x_raw = f64x2(*self.tin_l.get_unchecked(t), *self.tin_r.get_unchecked(t));
                    let mem = &mut self.mem;
                    // early diffusion: 6 stereo allpasses in f64x2
                    let mut y_v = x_raw;
                    for j in 0..6 {
                        let g_v = f64x2_splat(*g_in.get_unchecked(j));
                        let (kl, ol) = (*i_m.get_unchecked(j), *i_o.get_unchecked(j));
                        let (kr, or) = (*i_m.get_unchecked(j + 6), *i_o.get_unchecked(j + 6));
                        let d_v = f64x2(
                            mem_rd(mem, ol, kl, w.wrapping_sub(*ind_d.get_unchecked(j))),
                            mem_rd(mem, or, kr, w.wrapping_sub(*ind_d.get_unchecked(j + 6))),
                        );
                        let v_v = f64x2_sub(y_v, f64x2_mul(g_v, d_v));
                        mem_wr(mem, ol, kl, w, f64x2_extract_lane::<0>(v_v));
                        mem_wr(mem, or, kr, w, f64x2_extract_lane::<1>(v_v));
                        y_v = f64x2_add(d_v, f64x2_mul(g_v, v_v));
                    }
                    let x_v = f64x2_add(x_raw, f64x2_mul(f64x2_sub(y_v, x_raw), blend_v));
                    let xl = f64x2_extract_lane::<0>(x_v);
                    let xr = f64x2_extract_lane::<1>(x_v);
                    mem_wr(mem, e_ol, e_mk, w, xl);
                    mem_wr(mem, e_or, e_mk, w, xr);
                    // early reflections: paired L/R in f64x2
                    let mut er_v = f64x2_splat(0.0);
                    if !defer_er {
                        let e_ga = &self.e_ga;
                        for j in 0..n_e2 {
                            let j2 = j + n_e2;
                            let s_v = f64x2(
                                mem_rd(mem, *e_o_u.get_unchecked(j), e_mk, w.wrapping_sub(*e_d_u.get_unchecked(j))),
                                mem_rd(mem, *e_o_u.get_unchecked(j2), e_mk, w.wrapping_sub(*e_d_u.get_unchecked(j2))),
                            );
                            let g_v = f64x2(*e_ga.get_unchecked(j), *e_ga.get_unchecked(j2));
                            er_v = f64x2_add(er_v, f64x2_mul(s_v, g_v));
                        }
                    }
                    if k == 0 {
                        if !defer_er {
                            let out_v = f64x2_mul(er_v, e_g_v);
                            *self.tout_l.get_unchecked_mut(t) = f64x2_extract_lane::<0>(out_v);
                            *self.tout_r.get_unchecked_mut(t) = f64x2_extract_lane::<1>(out_v);
                        }
                        w = if w + 1 >= 0x40000000 { 0x100000 } else { w + 1 };
                        continue;
                    }
                    let wf = w as f64;
                    // swell: 2 stereo allpasses in f64x2 with precomputed constant delays
                    let mut sw_v = x_v;
                    for j in 0..2 {
                        let (ol, ml, dl) = (*s_o.get_unchecked(j), *s_m.get_unchecked(j), w.wrapping_sub(*sw_i.get_unchecked(j)));
                        let (or, mr, dr) = (*s_o.get_unchecked(j + 2), *s_m.get_unchecked(j + 2), w.wrapping_sub(*sw_i.get_unchecked(j + 2)));
                        let a_v = f64x2(*mem.get_unchecked(ol + (dl & ml)) as f64, *mem.get_unchecked(or + (dr & mr)) as f64);
                        let b_v = f64x2(*mem.get_unchecked(ol + (dl.wrapping_add(1) & ml)) as f64, *mem.get_unchecked(or + (dr.wrapping_add(1) & mr)) as f64);
                        let d_v = f64x2_add(a_v, f64x2_mul(f64x2_sub(b_v, a_v), *sw_f_v.get_unchecked(j)));
                        let v_v = f64x2_add(sw_v, f64x2_mul(neg_g_sw_v, d_v));
                        mem_wr(mem, ol, ml, w, f64x2_extract_lane::<0>(v_v));
                        mem_wr(mem, or, mr, w, f64x2_extract_lane::<1>(v_v));
                        sw_v = f64x2_add(d_v, f64x2_mul(g_sw_v, v_v));
                    }
                    sw_v = f64x2_add(x_v, f64x2_mul(f64x2_sub(sw_v, x_v), att_v));
                    if shim > 0. { sw_v = f64x2_add(sw_v, f64x2_splat(self.sh_out * shim)); }
                    let sl = f64x2_extract_lane::<0>(sw_v);
                    let sr = f64x2_extract_lane::<1>(sw_v);
                    // ring pass 1: 2 stages at a time in f64x2 (k is always 4 or 6)
                    for p in 0..pairs {
                        let i0 = p * 2;
                        let i1 = i0 + 1;
                        // exact RNG update order (i0 then i1)
                        for ii in [i0, i1] {
                            let c = *cnt.get_unchecked(ii) - 1.;
                            if c <= 0. {
                                *cnt.get_unchecked_mut(ii) = period * fmadd(0.5, rng.next(), 0.75);
                                if chaotic {
                                    let mut x = *chaos.get_unchecked(ii); x = 3.97 * x * (1. - x); if x <= 0. || x >= 1. { x = 0.37; }
                                    *chaos.get_unchecked_mut(ii) = x; *tg.get_unchecked_mut(ii) = fmadd(2., x, -1.);
                                } else { *tg.get_unchecked_mut(ii) = fmadd(2., rng.next(), -1.); }
                            } else {
                                *cnt.get_unchecked_mut(ii) = c;
                            }
                        }
                        let mc_v = v128_load(mc.as_ptr().add(i0) as *const v128);
                        let ms_v = v128_load(ms.as_ptr().add(i0) as *const v128);
                        let rc_v = v128_load(rc.as_ptr().add(i0) as *const v128);
                        let rs_v = v128_load(rs.as_ptr().add(i0) as *const v128);
                        let nmc = f64x2_sub(f64x2_mul(mc_v, rc_v), f64x2_mul(ms_v, rs_v));
                        let nms = f64x2_add(f64x2_mul(ms_v, rc_v), f64x2_mul(mc_v, rs_v));
                        v128_store(mc.as_mut_ptr().add(i0) as *mut v128, nmc);
                        v128_store(ms.as_mut_ptr().add(i0) as *mut v128, nms);
                        let tg_v = v128_load(tg.as_ptr().add(i0) as *const v128);
                        let r1_old = v128_load(r1.as_ptr().add(i0) as *const v128);
                        let r2_old = v128_load(r2.as_ptr().add(i0) as *const v128);
                        let q1 = f64x2_add(r1_old, f64x2_mul(ra_v, f64x2_sub(tg_v, r1_old)));
                        let q2 = f64x2_add(r2_old, f64x2_mul(ra_v, f64x2_sub(q1, r2_old)));
                        v128_store(r1.as_mut_ptr().add(i0) as *mut v128, q1);
                        v128_store(r2.as_mut_ptr().add(i0) as *mut v128, q2);
                        let ma_v = f64x2_mul(d_a_v, f64x2_add(f64x2_mul(k_s_v, nms), f64x2_add(f64x2_mul(k_r_v, q2), one_v)));
                        v128_store(m_a.as_mut_ptr().add(i0) as *mut v128, ma_v);
                        let r_v = if const_d {
                            let (o0, m0, k0) = (*d_o.get_unchecked(i0), *d_m.get_unchecked(i0), w.wrapping_sub(*d_i.get_unchecked(i0)));
                            let (o1, m1, k1) = (*d_o.get_unchecked(i1), *d_m.get_unchecked(i1), w.wrapping_sub(*d_i.get_unchecked(i1)));
                            let a_v = f64x2(*mem.get_unchecked(o0 + (k0 & m0)) as f64, *mem.get_unchecked(o1 + (k1 & m1)) as f64);
                            let b_v = f64x2(*mem.get_unchecked(o0 + (k0.wrapping_add(1) & m0)) as f64, *mem.get_unchecked(o1 + (k1.wrapping_add(1) & m1)) as f64);
                            let df_v = v128_load(d_f.as_ptr().add(i0) as *const v128);
                            f64x2_add(a_v, f64x2_mul(f64x2_sub(b_v, a_v), df_v))
                        } else {
                            let p0 = wf - *d_len.get_unchecked(i0) - dd_kd * (1. + f64x2_extract_lane::<0>(q2));
                            let p1 = wf - *d_len.get_unchecked(i1) - dd_kd * (1. + f64x2_extract_lane::<1>(q2));
                            f64x2(
                                mem_lerp(mem, *d_o.get_unchecked(i0), *d_m.get_unchecked(i0), p0),
                                mem_lerp(mem, *d_o.get_unchecked(i1), *d_m.get_unchecked(i1), p1),
                            )
                        };
                        let lo_old = v128_load(lo.as_ptr().add(i0) as *const v128);
                        let hp_old = v128_load(hp.as_ptr().add(i0) as *const v128);
                        let l_v = f64x2_add(lo_old, f64x2_mul(a_lo_v, f64x2_sub(r_v, lo_old)));
                        let h_v = f64x2_add(hp_old, f64x2_mul(a_hi_v, f64x2_sub(r_v, hp_old)));
                        v128_store(lo.as_mut_ptr().add(i0) as *mut v128, l_v);
                        v128_store(hp.as_mut_ptr().add(i0) as *mut v128, h_v);
                        let gl_v = v128_load(gl.as_ptr().add(i0) as *const v128);
                        let gm_v = v128_load(gm.as_ptr().add(i0) as *const v128);
                        let gh_v = v128_load(gh.as_ptr().add(i0) as *const v128);
                        let mut y_v = f64x2_add(
                            f64x2_mul(gl_v, l_v),
                            f64x2_add(f64x2_mul(gm_v, f64x2_sub(h_v, l_v)), f64x2_mul(gh_v, f64x2_sub(r_v, h_v))),
                        );
                        if sat > 0. {
                            y_v = f64x2_div(y_v, f64x2_add(one_v, f64x2_mul(sat_v, f64x2_abs(y_v))));
                        }
                        v128_store(o.as_mut_ptr().add(i0) as *mut v128, y_v);
                    }
                    // ring pass 2: 2 stages at a time in f64x2
                    let dn_v = f64x2_splat(dn);
                    for p in 0..pairs {
                        let i0 = p * 2;
                        let i1 = i0 + 1;
                        let in0 = *o.get_unchecked(if i0 == 0 { k - 1 } else { i0 - 1 }) + if i0 == 0 { sl } else if i0 == hk { sr } else { 0. };
                        let in1 = *o.get_unchecked(i0) + if i1 == hk { sr } else { 0. };
                        let mut x_v = f64x2(in0, in1);
                        let (m0, o0) = (*a1_m.get_unchecked(i0), *a1_o.get_unchecked(i0));
                        let (m1, o1) = (*a1_m.get_unchecked(i1), *a1_o.get_unchecked(i1));
                        let d_v = f64x2(
                            mem_lerp(mem, o0, m0, wf - *a1_len.get_unchecked(i0) - *m_a.get_unchecked(i0)),
                            mem_lerp(mem, o1, m1, wf - *a1_len.get_unchecked(i1) - *m_a.get_unchecked(i1)),
                        );
                        let v_v = f64x2_add(x_v, f64x2_mul(neg_g1_v, d_v));
                        mem_wr(mem, o0, m0, w, f64x2_extract_lane::<0>(v_v));
                        mem_wr(mem, o1, m1, w, f64x2_extract_lane::<1>(v_v));
                        x_v = f64x2_add(d_v, f64x2_mul(g1_v, v_v));

                        let (m0, o0, k0) = (*a2_m.get_unchecked(i0), *a2_o.get_unchecked(i0), w.wrapping_sub(*a2_i.get_unchecked(i0)));
                        let (m1, o1, k1) = (*a2_m.get_unchecked(i1), *a2_o.get_unchecked(i1), w.wrapping_sub(*a2_i.get_unchecked(i1)));
                        let a_v = f64x2(*mem.get_unchecked(o0 + (k0 & m0)) as f64, *mem.get_unchecked(o1 + (k1 & m1)) as f64);
                        let b_v = f64x2(*mem.get_unchecked(o0 + (k0.wrapping_add(1) & m0)) as f64, *mem.get_unchecked(o1 + (k1.wrapping_add(1) & m1)) as f64);
                        let a2f_v = v128_load(a2_f.as_ptr().add(i0) as *const v128);
                        let d_v = f64x2_add(a_v, f64x2_mul(f64x2_sub(b_v, a_v), a2f_v));
                        let v_v = f64x2_add(x_v, f64x2_mul(neg_g2_v, d_v));
                        mem_wr(mem, o0, m0, w, f64x2_extract_lane::<0>(v_v));
                        mem_wr(mem, o1, m1, w, f64x2_extract_lane::<1>(v_v));
                        x_v = f64x2_add(f64x2_add(d_v, f64x2_mul(g2_v, v_v)), dn_v);
                        mem_wr(mem, *d_o.get_unchecked(i0), *d_m.get_unchecked(i0), w, f64x2_extract_lane::<0>(x_v));
                        mem_wr(mem, *d_o.get_unchecked(i1), *d_m.get_unchecked(i1), w, f64x2_extract_lane::<1>(x_v));
                    }
                    for i in 1..k {
                        if i != hk {
                            let idx = *d_o.get_unchecked(i) + (w.wrapping_add(*inj_k.get_unchecked(i)) & *d_m.get_unchecked(i));
                            *mem.get_unchecked_mut(idx) += fmadd(sl, *inj_l.get_unchecked(i), sr * *inj_r.get_unchecked(i)) as f32;
                        }
                    }
                    dn = -dn;
                    // late taps: paired L/R in f64x2
                    let mut lr_v = f64x2_splat(0.0);
                    let t_ga = &self.t_ga;
                    for j in 0..n_t2 {
                        let j2 = j + n_t2;
                        let s_v = f64x2(
                            mem_rd(mem, *t_o_u.get_unchecked(j), *t_m_u.get_unchecked(j), w.wrapping_sub(*t_d_u.get_unchecked(j))),
                            mem_rd(mem, *t_o_u.get_unchecked(j2), *t_m_u.get_unchecked(j2), w.wrapping_sub(*t_d_u.get_unchecked(j2))),
                        );
                        let g_v = f64x2(*t_ga.get_unchecked(j), *t_ga.get_unchecked(j2));
                        lr_v = f64x2_add(lr_v, f64x2_mul(s_v, g_v));
                    }
                    lr_v = f64x2_mul(lr_v, l_g_v);
                    if shim > 0. {
                        self.shift((f64x2_extract_lane::<0>(lr_v) + f64x2_extract_lane::<1>(lr_v)) * 0.5);
                    }
                    let out_v = if defer_er { lr_v } else { f64x2_add(f64x2_mul(er_v, e_g_v), lr_v) };
                    *self.tout_l.get_unchecked_mut(t) = f64x2_extract_lane::<0>(out_v);
                    *self.tout_r.get_unchecked_mut(t) = f64x2_extract_lane::<1>(out_v);
                }
                w = if w + 1 >= 0x40000000 { 0x100000 } else { w + 1 };
            }
            if defer_er {
                unsafe { early_block(&self.mem, &e_o_u, &e_d_u, &self.e_ga, n_e, e_mk, w0, m, e_g, k != 0, &mut self.tout_l, &mut self.tout_r); }
            }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        for t in 0..m {
            let (mut xl, mut xr) = (self.tin_l[t], self.tin_r[t]);
            let mem = &mut self.mem;
            // early diffusion: six allpasses a side, blended in from the raw input (sparse) to all of it (dense)
            let (mut yl, mut yr) = (xl, xr);
            unsafe {
                for j in 0..6 {
                    let g = g_in[j];
                    let (kk, oo) = (i_m[j], i_o[j]);
                    let d = mem_rd(mem, oo, kk, w.wrapping_sub(ind_d[j]));
                    let v = fmadd(-g, d, yl);
                    mem_wr(mem, oo, kk, w, v);
                    yl = fmadd(g, v, d);
                    let (kk, oo) = (i_m[j + 6], i_o[j + 6]);
                    let d = mem_rd(mem, oo, kk, w.wrapping_sub(ind_d[j + 6]));
                    let v = fmadd(-g, d, yr);
                    mem_wr(mem, oo, kk, w, v);
                    yr = fmadd(g, v, d);
                }
                xl = fmadd(yl - xl, blend, xl); xr = fmadd(yr - xr, blend, xr);
                mem_wr(mem, e_ol, e_mk, w, xl); mem_wr(mem, e_or, e_mk, w, xr);
                let (mut el, mut er) = (0., 0.);
                let e_ga = &self.e_ga;
                for j in 0..n_e2 { el = fmadd(mem_rd(mem, *e_o_u.get_unchecked(j), e_mk, w.wrapping_sub(*e_d_u.get_unchecked(j))), *e_ga.get_unchecked(j), el); }
                for j in n_e2..n_e { er = fmadd(mem_rd(mem, *e_o_u.get_unchecked(j), e_mk, w.wrapping_sub(*e_d_u.get_unchecked(j))), *e_ga.get_unchecked(j), er); }
                if k == 0 {
                    self.tout_l[t] = el * e_g; self.tout_r[t] = er * e_g;
                    w = if w + 1 >= 0x40000000 { 0x100000 } else { w + 1 };
                    continue;
                }
                let wf = w as f64;
                // the swell: two long allpasses a side, blended in by the attack
                let (mut sl, mut sr) = (xl, xr);
                for j in 0..2 {
                    let d = mem_lerp_const(mem, s_o[j], s_m[j], w.wrapping_sub(sw_i[j]), sw_f[j]);
                    let v = fmadd(-g_sw, d, sl); mem_wr(mem, s_o[j], s_m[j], w, v); sl = fmadd(g_sw, v, d);
                    let d = mem_lerp_const(mem, s_o[j + 2], s_m[j + 2], w.wrapping_sub(sw_i[j + 2]), sw_f[j + 2]);
                    let v = fmadd(-g_sw, d, sr); mem_wr(mem, s_o[j + 2], s_m[j + 2], w, v); sr = fmadd(g_sw, v, d);
                }
                sl = fmadd(sl - xl, att, xl); sr = fmadd(sr - xr, att, xr);
                if shim > 0. { sl = fmadd(self.sh_out, shim, sl); sr = fmadd(self.sh_out, shim, sr); }
                // the ring: read every stage's delay, three-band decay and saturation
                for i in 0..k {
                    let (cc, ss) = (mc[i], ms[i]);
                    mc[i] = fmadd(cc, rc[i], -ss * rs[i]);
                    ms[i] = fmadd(ss, rc[i], cc * rs[i]);
                    cnt[i] -= 1.;
                    if cnt[i] <= 0. {
                        cnt[i] = period * fmadd(0.5, rng.next(), 0.75);
                        if chaotic {
                            let mut x = chaos[i]; x = 3.97 * x * (1. - x); if x <= 0. || x >= 1. { x = 0.37; }
                            chaos[i] = x; tg[i] = fmadd(2., x, -1.);
                        } else { tg[i] = fmadd(2., rng.next(), -1.); }
                    }
                    let q1 = fmadd(ra, tg[i] - r1[i], r1[i]);
                    let q2 = fmadd(ra, q1 - r2[i], r2[i]);
                    r1[i] = q1; r2[i] = q2;
                    m_a[i] = d_a * fmadd(k_s, ms[i], fmadd(k_r, q2, 1.));
                    let r = if const_d {
                        mem_lerp_const(mem, d_o[i], d_m[i], w.wrapping_sub(d_i[i]), d_f[i])
                    } else {
                        let pos = wf - d_len[i] - dd_kd * (1. + q2);
                        mem_lerp(mem, d_o[i], d_m[i], pos)
                    };
                    let l = fmadd(a_lo, r - lo[i], lo[i]);
                    let h = fmadd(a_hi, r - hp[i], hp[i]);
                    lo[i] = l; hp[i] = h;
                    let mut y = fmadd(gl[i], l, fmadd(gm[i], h - l, gh[i] * (r - h)));
                    if sat > 0. { y /= fmadd(sat, y.abs(), 1.); }
                    o[i] = y;
                }
                // write each stage from the one before: the modulated allpass, the second allpass, the delay
                for i in 0..k {
                    let mut x = o[if i == 0 { k - 1 } else { i - 1 }] + if i == 0 { sl } else if i == hk { sr } else { 0. };
                    let (kk, oo) = (a1_m[i], a1_o[i]);
                    let d = mem_lerp(mem, oo, kk, wf - a1_len[i] - m_a[i]);
                    let v = fmadd(-g1, d, x); mem_wr(mem, oo, kk, w, v); x = fmadd(g1, v, d);
                    let (kk, oo) = (a2_m[i], a2_o[i]);
                    let d = mem_lerp_const(mem, oo, kk, w.wrapping_sub(a2_i[i]), a2_f[i]);
                    let v = fmadd(-g2, d, x); mem_wr(mem, oo, kk, w, v); x = fmadd(g2, v, d);
                    mem_wr(mem, d_o[i], d_m[i], w, x + dn);
                }
                for i in 1..k {
                    if i != hk {
                        let idx = d_o[i] + (w.wrapping_add(inj_k[i]) & d_m[i]);
                        *mem.get_unchecked_mut(idx) += fmadd(sl, inj_l[i], sr * inj_r[i]) as f32;
                    }
                }
                dn = -dn;
                let (mut ll, mut lr) = (0., 0.);
                let t_ga = &self.t_ga;
                for j in 0..n_t2 { ll = fmadd(mem_rd(mem, *t_o_u.get_unchecked(j), *t_m_u.get_unchecked(j), w.wrapping_sub(*t_d_u.get_unchecked(j))), *t_ga.get_unchecked(j), ll); }
                for j in n_t2..n_t { lr = fmadd(mem_rd(mem, *t_o_u.get_unchecked(j), *t_m_u.get_unchecked(j), w.wrapping_sub(*t_d_u.get_unchecked(j))), *t_ga.get_unchecked(j), lr); }
                ll *= l_g; lr *= l_g;
                if shim > 0. { self.shift((ll + lr) * 0.5); }
                self.tout_l[t] = fmadd(el, e_g, ll); self.tout_r[t] = fmadd(er, e_g, lr);
            }
            w = if w + 1 >= 0x40000000 { 0x100000 } else { w + 1 };
        }
        // 1-step Newton-Raphson renorm (zero libm::hypot, exact to <1e-16)
        for i in 0..k {
            let inv = 0.5 * (3.0 - fmadd(mc[i], mc[i], ms[i] * ms[i]));
            mc[i] *= inv; ms[i] *= inv;
        }
        self.mc = mc; self.ms = ms; self.cnt = cnt; self.chaos = chaos; self.tg = tg;
        self.r1 = r1; self.r2 = r2; self.m_a = m_a; self.lo = lo; self.hp = hp; self.o = o;
        self.rng = rng; self.w = w as i64; self.dn = dn;
    }
    /// shimmer: two crossfaded grains read at the pitch ratio, lowpassed and soft-limited, fed back into the ring
    fn shift(&mut self, x: f64) {
        let b = &mut self.sh_buf; let mm = self.sh_size - 1; let ww = self.sh_win; let w = self.sh_w as usize;
        assert!(b.len() == self.sh_size);
        unsafe { *b.get_unchecked_mut(w & mm) = x as f32; }
        let mut p = self.sh_p + (1. - self.sh_ratio) / ww; p -= p.floor(); self.sh_p = p;
        let mut q = p + 0.5; if q >= 1. { q -= 1.; }
        let wf = w as f64;
        let (ya, yb) = unsafe {
            let pa = wf - p * ww - 1.; let ia = pa.floor() as i64; let fa = pa - ia as f64;
            let a0 = *b.get_unchecked((ia as usize) & mm) as f64;
            let a1 = *b.get_unchecked(((ia + 1) as usize) & mm) as f64;
            let ya = fmadd(a1 - a0, fa, a0);
            let pb = wf - q * ww - 1.; let ib = pb.floor() as i64; let fb = pb - ib as f64;
            let b0 = *b.get_unchecked((ib as usize) & mm) as f64;
            let b1 = *b.get_unchecked(((ib + 1) as usize) & mm) as f64;
            let yb = fmadd(b1 - b0, fb, b0);
            (ya, yb)
        };
        // sin^2(pi*p) + sin^2(pi*(p+0.5)) = sin^2 + cos^2 = 1: one polynomial sin, zero libm
        let sa = fast_sin_pi(p); let wa = sa * sa; let wb = 1.0 - wa;
        let y = fmadd(ya, wa, yb * wb);
        self.sh_w = (self.sh_w + 1) & 0x3fffffff;
        self.sh_lp = fmadd(self.sh_a, y - self.sh_lp, self.sh_lp);
        self.sh_out = self.sh_lp / (1. + self.sh_lp.abs());
    }
}
#[allow(dead_code)]
const _SQ: f64 = SQRT_2;
