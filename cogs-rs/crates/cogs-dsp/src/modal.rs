//! The modal synth (engine.worklet.js, and `synth()` in sim.js): a strike excites up to 12 resonant modes, each a
//! decaying complex rotation, through a raised-cosine contact pulse. 64 voices; a key restruck takes its own voice,
//! a full engine steals the quietest voice through a short fade.

use crate::{Aux, Sends, FIELD_SLOTS};
use serde_json::Value;
use std::collections::VecDeque;

pub const MAXM: usize = 12;
const GROUPS: usize = 3; // 3 × 4 SIMD lanes = 12 modes
const LN1000: f64 = 6.907755278982137;
pub const PARTIALS_MAX: usize = 12;

/// One strike: partial frequencies (Hz), gains and decay times (s, to -60 dB), at a frame.
#[derive(Clone, Copy, Debug)]
pub struct Strike {
    pub at: u64,
    pub key: u32,
    pub amp: f64,
    /// contact time, s: the length of the excitation pulse
    pub contact: f64,
    /// attack, s
    pub attack: f64,
    pub pan: f64,
    pub n: usize,
    pub f: [f64; MAXM],
    pub g: [f64; MAXM],
    pub t: [f64; MAXM],
    pub sends: Sends,
}

pub const BODIES: [&str; 5] = ["harmonic", "bell", "plate", "bar", "bowl"];
const BODY_RAW: [[f64; 5]; 5] = [[1., 2., 3., 4., 5.], [1., 1.183, 1.506, 2.0, 2.514], [1., 1.594, 2.136, 2.653, 3.156], [1., 2.756, 5.404, 8.933, 13.34], [1., 2.32, 4.25, 6.63, 9.38]];
/// A body's measured modes, tuned: a mode off the harmonic series moves to the nearest equal-tempered interval.
fn tune_mode(r: f64) -> f64 { if (r - r.round()).abs() < 0.02 { (r + 0.5).floor() } else { 2f64.powf(((12. * r.log2()) + 0.5).floor() / 12.) } }
/// Partials past a body's measured modes continue on the harmonic series, from the first whole multiple above its last mode.
fn body_ratio(f: &[f64; 5], k: usize) -> f64 { if k < 5 { f[k] } else { (f[4] + 1e-9).ceil() + k as f64 - 5. } }

/// The modal voice's knobs (VOICES.synth), as a save carries them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModalVoice { pub note: f64, pub octave: f64, pub semi: f64, pub body: u8, pub partials: usize, pub bright: f64, pub even: f64, pub bend: f64,
    pub hard: f64, pub attack: f64, pub decay: f64, pub damp: f64 }
impl Default for ModalVoice {
    fn default() -> Self { ModalVoice { note: 60., octave: 0., semi: 0., body: 1, partials: 8, bright: 0.6, even: 1., bend: 1., hard: 0.6, attack: 0., decay: 1.2, damp: 0.8 } }
}
/// [key, label, min, max, step] (VOICE_DEFS.synth; body is a choice of BODIES)
pub const MODAL_DEFS: [(&str, &str, f64, f64, f64); 11] = [("note", "note", 12., 108., 1.), ("octave", "octave", -3., 3., 1.), ("semi", "semitones", -12., 12., 1.),
    ("partials", "partials", 1., 12., 1.), ("bright", "bright", 0., 1., 0.01), ("even", "even partials", 0., 1., 0.01), ("bend", "bend", 0., 1., 0.01),
    ("hard", "hard", 0., 1., 0.01), ("attack", "attack s", 0., 1., 0.005), ("decay", "decay s", 0.02, 8., 0.01), ("damp", "damp", 0., 2., 0.01)];
impl ModalVoice {
    pub fn from_json(j: &Value) -> Self {
        let mut v = Self::default();
        let num = |k: &str| j.get(k).map(crate::patch::js_num).filter(|x| x.is_finite());
        for (k, _, lo, hi, _) in MODAL_DEFS {
            if let Some(x) = num(k) { let x = x.clamp(lo, hi); match k {
                "note" => v.note = x, "octave" => v.octave = x, "semi" => v.semi = x, "partials" => v.partials = x as usize, "bright" => v.bright = x, "even" => v.even = x,
                "bend" => v.bend = x, "hard" => v.hard = x, "attack" => v.attack = x, "decay" => v.decay = x, _ => v.damp = x } }
        }
        if let Some(b) = j.get("body").and_then(|b| b.as_str()).and_then(|b| BODIES.iter().position(|x| *x == b)) { v.body = b as u8; }
        v
    }
    /// synth(): additive, `partials` ringing modes at the body's ratios, bent toward harmonic, each decaying by its
    /// ratio^-damp. `midi` before the voice's own octave and semitones; x is the hit's velocity 0..1.
    #[allow(clippy::too_many_arguments)]
    pub fn strike(&self, at: u64, key: u32, midi: f64, amp: f64, pan: f64, x: f64, hold: f64, dark: f64, sends: Sends) -> Strike {
        let raw = BODY_RAW[self.body as usize % 5];
        let body: [f64; 5] = std::array::from_fn(|i| tune_mode(raw[i]));
        let f0 = 440. * 2f64.powf(((midi + 12. * self.octave + self.semi).clamp(0., 127.) - 69.) / 12.);
        let mut s = Strike { at, key, amp: 0., contact: 0., attack: self.attack, pan, n: 0, f: [0.; MAXM], g: [0.; MAXM], t: [0.; MAXM], sends };
        let mut e = 0.;
        for k in 0..self.partials.min(PARTIALS_MAX) {
            let r = k as f64 + 1. + (body_ratio(&body, k) - k as f64 - 1.) * self.bend;
            let gk = self.bright.powi(k as i32) * (if k % 2 == 1 { self.even } else { 1. }) * (-dark * k as f64).exp();
            s.f[k] = f0 * r; s.g[k] = gk; s.t[k] = (hold * 1.5).max(self.decay * r.powf(-self.damp)); e += gk * gk; s.n = k + 1;
        }
        s.amp = amp * (1.3 / e.sqrt()).min(1.) * 0.3;
        s.contact = ((0.0016 - 0.0014 * self.hard) * x.max(0.02).powf(-0.35)).clamp(0.00012, 0.004);
        s
    }
}

#[derive(Clone, Copy, Default)]
#[repr(align(16))]
struct ModeGroup {
    zr: [f32; 4],
    zi: [f32; 4],
    kr: [f32; 4],
    ki: [f32; 4],
    xg: [f32; 4],
}

#[derive(Clone, Copy)]
struct Voice {
    on: bool,
    key: u32,
    ng: usize, // active groups 0..=3
    groups: [ModeGroup; GROUPS],
    c_n: usize,
    c_len: usize,
    dl: usize,
    env: f32,
    env_step: f32,
    fade: f32,
    fade_step: f32,
    pend: Option<Strike>,
    pl: f32,
    pr: f32,
    pl_t: f32,
    pr_t: f32,
    e: f32,
    snd: Sends,
}
impl Default for Voice {
    fn default() -> Self {
        Voice {
            on: false, key: 0, ng: 0, groups: [ModeGroup::default(); GROUPS],
            c_n: 0, c_len: 0, dl: 0, env: 0., env_step: 0., fade: 0., fade_step: 0., pend: None,
            pl: 0., pr: 0., pl_t: 0., pr_t: 0., e: 0., snd: Sends::default(),
        }
    }
}

/// Step 4 complex modes in parallel: (nr, ni) = (kr*r - ki*i + exc*xg, kr*i + ki*r), returning sum of nr lanes.
#[inline(always)]
fn step_modes_steady(
    groups: &mut [ModeGroup; GROUPS],
    mask: u8,
    vb: &mut [f32],
) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let mut r0 = vld1q_f32(groups[0].zr.as_ptr());
        let mut i0 = vld1q_f32(groups[0].zi.as_ptr());
        let kr0 = vld1q_f32(groups[0].kr.as_ptr());
        let ki0 = vld1q_f32(groups[0].ki.as_ptr());
        let mut r1 = vld1q_f32(groups[1].zr.as_ptr());
        let mut i1 = vld1q_f32(groups[1].zi.as_ptr());
        let kr1 = vld1q_f32(groups[1].kr.as_ptr());
        let ki1 = vld1q_f32(groups[1].ki.as_ptr());
        let mut r2 = vld1q_f32(groups[2].zr.as_ptr());
        let mut i2 = vld1q_f32(groups[2].zi.as_ptr());
        let kr2 = vld1q_f32(groups[2].kr.as_ptr());
        let ki2 = vld1q_f32(groups[2].ki.as_ptr());
        let m0 = (mask & 1) != 0;
        let m1 = (mask & 2) != 0;
        let m2 = (mask & 4) != 0;
        match mask {
            7 => {
                for out in vb.iter_mut() {
                    let nr0 = vfmsq_f32(vmulq_f32(kr0, r0), ki0, i0);
                    i0 = vfmaq_f32(vmulq_f32(kr0, i0), ki0, r0);
                    r0 = nr0;
                    let nr1 = vfmsq_f32(vmulq_f32(kr1, r1), ki1, i1);
                    i1 = vfmaq_f32(vmulq_f32(kr1, i1), ki1, r1);
                    r1 = nr1;
                    let nr2 = vfmsq_f32(vmulq_f32(kr2, r2), ki2, i2);
                    i2 = vfmaq_f32(vmulq_f32(kr2, i2), ki2, r2);
                    r2 = nr2;
                    *out = vaddvq_f32(vaddq_f32(vaddq_f32(nr0, nr1), nr2));
                }
            }
            3 => {
                for out in vb.iter_mut() {
                    let nr0 = vfmsq_f32(vmulq_f32(kr0, r0), ki0, i0);
                    i0 = vfmaq_f32(vmulq_f32(kr0, i0), ki0, r0);
                    r0 = nr0;
                    let nr1 = vfmsq_f32(vmulq_f32(kr1, r1), ki1, i1);
                    i1 = vfmaq_f32(vmulq_f32(kr1, i1), ki1, r1);
                    r1 = nr1;
                    *out = vaddvq_f32(vaddq_f32(nr0, nr1));
                }
            }
            1 => {
                for out in vb.iter_mut() {
                    let nr0 = vfmsq_f32(vmulq_f32(kr0, r0), ki0, i0);
                    i0 = vfmaq_f32(vmulq_f32(kr0, i0), ki0, r0);
                    r0 = nr0;
                    *out = vaddvq_f32(nr0);
                }
            }
            _ => {
                for out in vb.iter_mut() {
                    let mut acc = vdupq_n_f32(0.0);
                    if m0 {
                        let nr = vfmsq_f32(vmulq_f32(kr0, r0), ki0, i0);
                        i0 = vfmaq_f32(vmulq_f32(kr0, i0), ki0, r0);
                        r0 = nr; acc = vaddq_f32(acc, nr);
                    }
                    if m1 {
                        let nr = vfmsq_f32(vmulq_f32(kr1, r1), ki1, i1);
                        i1 = vfmaq_f32(vmulq_f32(kr1, i1), ki1, r1);
                        r1 = nr; acc = vaddq_f32(acc, nr);
                    }
                    if m2 {
                        let nr = vfmsq_f32(vmulq_f32(kr2, r2), ki2, i2);
                        i2 = vfmaq_f32(vmulq_f32(kr2, i2), ki2, r2);
                        r2 = nr; acc = vaddq_f32(acc, nr);
                    }
                    *out = vaddvq_f32(acc);
                }
            }
        }
        let mut e = 0f32;
        if m0 { vst1q_f32(groups[0].zr.as_mut_ptr(), r0); vst1q_f32(groups[0].zi.as_mut_ptr(), i0); e += vaddvq_f32(vfmaq_f32(vmulq_f32(r0, r0), i0, i0)); }
        if m1 { vst1q_f32(groups[1].zr.as_mut_ptr(), r1); vst1q_f32(groups[1].zi.as_mut_ptr(), i1); e += vaddvq_f32(vfmaq_f32(vmulq_f32(r1, r1), i1, i1)); }
        if m2 { vst1q_f32(groups[2].zr.as_mut_ptr(), r2); vst1q_f32(groups[2].zi.as_mut_ptr(), i2); e += vaddvq_f32(vfmaq_f32(vmulq_f32(r2, r2), i2, i2)); }
        return e;
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use core::arch::x86_64::*;
        #[inline(always)]
        unsafe fn hsum4(v: __m128) -> f32 {
            let shuf = _mm_movehl_ps(v, v);
            let sums = _mm_add_ps(v, shuf);
            let shuf2 = _mm_shuffle_ps(sums, sums, 1);
            _mm_cvtss_f32(_mm_add_ss(sums, shuf2))
        }
        let mut r0 = _mm_loadu_ps(groups[0].zr.as_ptr());
        let mut i0 = _mm_loadu_ps(groups[0].zi.as_ptr());
        let kr0 = _mm_loadu_ps(groups[0].kr.as_ptr());
        let ki0 = _mm_loadu_ps(groups[0].ki.as_ptr());
        let mut r1 = _mm_loadu_ps(groups[1].zr.as_ptr());
        let mut i1 = _mm_loadu_ps(groups[1].zi.as_ptr());
        let kr1 = _mm_loadu_ps(groups[1].kr.as_ptr());
        let ki1 = _mm_loadu_ps(groups[1].ki.as_ptr());
        let mut r2 = _mm_loadu_ps(groups[2].zr.as_ptr());
        let mut i2 = _mm_loadu_ps(groups[2].zi.as_ptr());
        let kr2 = _mm_loadu_ps(groups[2].kr.as_ptr());
        let ki2 = _mm_loadu_ps(groups[2].ki.as_ptr());
        let m0 = (mask & 1) != 0;
        let m1 = (mask & 2) != 0;
        let m2 = (mask & 4) != 0;
        match mask {
            7 => {
                for out in vb.iter_mut() {
                    let nr0 = _mm_sub_ps(_mm_mul_ps(kr0, r0), _mm_mul_ps(ki0, i0));
                    i0 = _mm_add_ps(_mm_mul_ps(kr0, i0), _mm_mul_ps(ki0, r0));
                    r0 = nr0;
                    let nr1 = _mm_sub_ps(_mm_mul_ps(kr1, r1), _mm_mul_ps(ki1, i1));
                    i1 = _mm_add_ps(_mm_mul_ps(kr1, i1), _mm_mul_ps(ki1, r1));
                    r1 = nr1;
                    let nr2 = _mm_sub_ps(_mm_mul_ps(kr2, r2), _mm_mul_ps(ki2, i2));
                    i2 = _mm_add_ps(_mm_mul_ps(kr2, i2), _mm_mul_ps(ki2, r2));
                    r2 = nr2;
                    *out = hsum4(_mm_add_ps(_mm_add_ps(nr0, nr1), nr2));
                }
            }
            3 => {
                for out in vb.iter_mut() {
                    let nr0 = _mm_sub_ps(_mm_mul_ps(kr0, r0), _mm_mul_ps(ki0, i0));
                    i0 = _mm_add_ps(_mm_mul_ps(kr0, i0), _mm_mul_ps(ki0, r0));
                    r0 = nr0;
                    let nr1 = _mm_sub_ps(_mm_mul_ps(kr1, r1), _mm_mul_ps(ki1, i1));
                    i1 = _mm_add_ps(_mm_mul_ps(kr1, i1), _mm_mul_ps(ki1, r1));
                    r1 = nr1;
                    *out = hsum4(_mm_add_ps(nr0, nr1));
                }
            }
            1 => {
                for out in vb.iter_mut() {
                    let nr0 = _mm_sub_ps(_mm_mul_ps(kr0, r0), _mm_mul_ps(ki0, i0));
                    i0 = _mm_add_ps(_mm_mul_ps(kr0, i0), _mm_mul_ps(ki0, r0));
                    r0 = nr0;
                    *out = hsum4(nr0);
                }
            }
            _ => {
                for out in vb.iter_mut() {
                    let mut acc = _mm_setzero_ps();
                    if m0 {
                        let nr = _mm_sub_ps(_mm_mul_ps(kr0, r0), _mm_mul_ps(ki0, i0));
                        i0 = _mm_add_ps(_mm_mul_ps(kr0, i0), _mm_mul_ps(ki0, r0));
                        r0 = nr; acc = _mm_add_ps(acc, nr);
                    }
                    if m1 {
                        let nr = _mm_sub_ps(_mm_mul_ps(kr1, r1), _mm_mul_ps(ki1, i1));
                        i1 = _mm_add_ps(_mm_mul_ps(kr1, i1), _mm_mul_ps(ki1, r1));
                        r1 = nr; acc = _mm_add_ps(acc, nr);
                    }
                    if m2 {
                        let nr = _mm_sub_ps(_mm_mul_ps(kr2, r2), _mm_mul_ps(ki2, i2));
                        i2 = _mm_add_ps(_mm_mul_ps(kr2, i2), _mm_mul_ps(ki2, r2));
                        r2 = nr; acc = _mm_add_ps(acc, nr);
                    }
                    *out = hsum4(acc);
                }
            }
        }
        let mut e = 0f32;
        if m0 { _mm_storeu_ps(groups[0].zr.as_mut_ptr(), r0); _mm_storeu_ps(groups[0].zi.as_mut_ptr(), i0); e += hsum4(_mm_add_ps(_mm_mul_ps(r0, r0), _mm_mul_ps(i0, i0))); }
        if m1 { _mm_storeu_ps(groups[1].zr.as_mut_ptr(), r1); _mm_storeu_ps(groups[1].zi.as_mut_ptr(), i1); e += hsum4(_mm_add_ps(_mm_mul_ps(r1, r1), _mm_mul_ps(i1, i1))); }
        if m2 { _mm_storeu_ps(groups[2].zr.as_mut_ptr(), r2); _mm_storeu_ps(groups[2].zi.as_mut_ptr(), i2); e += hsum4(_mm_add_ps(_mm_mul_ps(r2, r2), _mm_mul_ps(i2, i2))); }
        return e;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        #[inline(always)]
        fn hsum4(v: v128) -> f32 {
            let hi = i32x4_shuffle::<2, 3, 0, 1>(v, v);
            let s1 = f32x4_add(v, hi);
            let s2 = i32x4_shuffle::<1, 0, 3, 2>(s1, s1);
            f32x4_extract_lane::<0>(f32x4_add(s1, s2))
        }
        let mut r0 = v128_load(groups[0].zr.as_ptr() as *const v128);
        let mut i0 = v128_load(groups[0].zi.as_ptr() as *const v128);
        let kr0 = v128_load(groups[0].kr.as_ptr() as *const v128);
        let ki0 = v128_load(groups[0].ki.as_ptr() as *const v128);
        let mut r1 = v128_load(groups[1].zr.as_ptr() as *const v128);
        let mut i1 = v128_load(groups[1].zi.as_ptr() as *const v128);
        let kr1 = v128_load(groups[1].kr.as_ptr() as *const v128);
        let ki1 = v128_load(groups[1].ki.as_ptr() as *const v128);
        let mut r2 = v128_load(groups[2].zr.as_ptr() as *const v128);
        let mut i2 = v128_load(groups[2].zi.as_ptr() as *const v128);
        let kr2 = v128_load(groups[2].kr.as_ptr() as *const v128);
        let ki2 = v128_load(groups[2].ki.as_ptr() as *const v128);
        let m0 = (mask & 1) != 0;
        let m1 = (mask & 2) != 0;
        let m2 = (mask & 4) != 0;
        match mask {
            7 => {
                for out in vb.iter_mut() {
                    let nr0 = f32x4_sub(f32x4_mul(kr0, r0), f32x4_mul(ki0, i0));
                    i0 = f32x4_add(f32x4_mul(kr0, i0), f32x4_mul(ki0, r0));
                    r0 = nr0;
                    let nr1 = f32x4_sub(f32x4_mul(kr1, r1), f32x4_mul(ki1, i1));
                    i1 = f32x4_add(f32x4_mul(kr1, i1), f32x4_mul(ki1, r1));
                    r1 = nr1;
                    let nr2 = f32x4_sub(f32x4_mul(kr2, r2), f32x4_mul(ki2, i2));
                    i2 = f32x4_add(f32x4_mul(kr2, i2), f32x4_mul(ki2, r2));
                    r2 = nr2;
                    *out = hsum4(f32x4_add(f32x4_add(nr0, nr1), nr2));
                }
            }
            3 => {
                for out in vb.iter_mut() {
                    let nr0 = f32x4_sub(f32x4_mul(kr0, r0), f32x4_mul(ki0, i0));
                    i0 = f32x4_add(f32x4_mul(kr0, i0), f32x4_mul(ki0, r0));
                    r0 = nr0;
                    let nr1 = f32x4_sub(f32x4_mul(kr1, r1), f32x4_mul(ki1, i1));
                    i1 = f32x4_add(f32x4_mul(kr1, i1), f32x4_mul(ki1, r1));
                    r1 = nr1;
                    *out = hsum4(f32x4_add(nr0, nr1));
                }
            }
            1 => {
                for out in vb.iter_mut() {
                    let nr0 = f32x4_sub(f32x4_mul(kr0, r0), f32x4_mul(ki0, i0));
                    i0 = f32x4_add(f32x4_mul(kr0, i0), f32x4_mul(ki0, r0));
                    r0 = nr0;
                    *out = hsum4(nr0);
                }
            }
            _ => {
                for out in vb.iter_mut() {
                    let mut acc = f32x4_splat(0.0);
                    if m0 {
                        let nr = f32x4_sub(f32x4_mul(kr0, r0), f32x4_mul(ki0, i0));
                        i0 = f32x4_add(f32x4_mul(kr0, i0), f32x4_mul(ki0, r0));
                        r0 = nr; acc = f32x4_add(acc, nr);
                    }
                    if m1 {
                        let nr = f32x4_sub(f32x4_mul(kr1, r1), f32x4_mul(ki1, i1));
                        i1 = f32x4_add(f32x4_mul(kr1, i1), f32x4_mul(ki1, r1));
                        r1 = nr; acc = f32x4_add(acc, nr);
                    }
                    if m2 {
                        let nr = f32x4_sub(f32x4_mul(kr2, r2), f32x4_mul(ki2, i2));
                        i2 = f32x4_add(f32x4_mul(kr2, i2), f32x4_mul(ki2, r2));
                        r2 = nr; acc = f32x4_add(acc, nr);
                    }
                    *out = hsum4(acc);
                }
            }
        }
        let mut e = 0f32;
        if m0 { v128_store(groups[0].zr.as_mut_ptr() as *mut v128, r0); v128_store(groups[0].zi.as_mut_ptr() as *mut v128, i0); e += hsum4(f32x4_add(f32x4_mul(r0, r0), f32x4_mul(i0, i0))); }
        if m1 { v128_store(groups[1].zr.as_mut_ptr() as *mut v128, r1); v128_store(groups[1].zi.as_mut_ptr() as *mut v128, i1); e += hsum4(f32x4_add(f32x4_mul(r1, r1), f32x4_mul(i1, i1))); }
        if m2 { v128_store(groups[2].zr.as_mut_ptr() as *mut v128, r2); v128_store(groups[2].zi.as_mut_ptr() as *mut v128, i2); e += hsum4(f32x4_add(f32x4_mul(r2, r2), f32x4_mul(i2, i2))); }
        return e;
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        vb.fill(0.);
        let mut e = 0f32;
        for g in 0..GROUPS {
            if (mask & (1u8 << g)) == 0 { continue; }
            let mg = &mut groups[g];
            let (mut r, mut i) = (mg.zr, mg.zi);
            let (kr, ki) = (mg.kr, mg.ki);
            for out in vb.iter_mut() {
                let mut sum = 0f32;
                for l in 0..4 {
                    let nr = crate::fmadd32(kr[l], r[l], -ki[l] * i[l]);
                    let ni = crate::fmadd32(kr[l], i[l], ki[l] * r[l]);
                    r[l] = nr; i[l] = ni; sum += nr;
                }
                *out += sum;
            }
            mg.zr = r; mg.zi = i;
            for l in 0..4 { e = crate::fmadd32(r[l], r[l], crate::fmadd32(i[l], i[l], e)); }
        }
        e
    }
}

#[inline(always)]
fn step_modes_exciting(
    groups: &mut [ModeGroup; GROUPS],
    ng: usize,
    exc: &[f32],
    vb: &mut [f32],
) -> f32 {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        #[inline(always)]
        fn hsum4(v: v128) -> f32 {
            let hi = i32x4_shuffle::<2, 3, 0, 1>(v, v);
            let s1 = f32x4_add(v, hi);
            let s2 = i32x4_shuffle::<1, 0, 3, 2>(s1, s1);
            f32x4_extract_lane::<0>(f32x4_add(s1, s2))
        }
        vb.fill(0.);
        let mut e = 0f32;
        for mg in &mut groups[..ng.min(GROUPS)] {
            let mut r = v128_load(mg.zr.as_ptr() as *const v128);
            let mut i = v128_load(mg.zi.as_ptr() as *const v128);
            let kr = v128_load(mg.kr.as_ptr() as *const v128);
            let ki = v128_load(mg.ki.as_ptr() as *const v128);
            let xg = v128_load(mg.xg.as_ptr() as *const v128);
            for (&ex, out) in exc.iter().zip(vb.iter_mut()) {
                let exv = f32x4_splat(ex);
                let nr = f32x4_add(f32x4_sub(f32x4_mul(kr, r), f32x4_mul(ki, i)), f32x4_mul(exv, xg));
                let ni = f32x4_add(f32x4_mul(kr, i), f32x4_mul(ki, r));
                r = nr;
                i = ni;
                *out += hsum4(nr);
            }
            v128_store(mg.zr.as_mut_ptr() as *mut v128, r);
            v128_store(mg.zi.as_mut_ptr() as *mut v128, i);
            e += hsum4(f32x4_add(f32x4_mul(r, r), f32x4_mul(i, i)));
        }
        return e;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
    vb.fill(0.);
    let mut e = 0f32;
    for mg in &mut groups[..ng.min(GROUPS)] {
        let (mut r, mut i) = (mg.zr, mg.zi);
        let (kr, ki, xg) = (mg.kr, mg.ki, mg.xg);
        for (&ex, out) in exc.iter().zip(vb.iter_mut()) {
            let mut sum = 0f32;
            for l in 0..4 {
                let nr = crate::fmadd32(kr[l], r[l], crate::fmadd32(-ki[l], i[l], ex * xg[l]));
                let ni = crate::fmadd32(kr[l], i[l], ki[l] * r[l]);
                r[l] = nr; i[l] = ni; sum += nr;
            }
            *out += sum;
        }
        mg.zr = r; mg.zi = i;
        for l in 0..4 { e = crate::fmadd32(r[l], r[l], crate::fmadd32(i[l], i[l], e)); }
    }
    e
    }
}

pub struct Modal {
    fs: f64,
    nv: usize,
    voices: Vec<Voice>,
    active_mask: u64,
    exc: Vec<f32>,
    vb: Vec<f32>,
    vl: Vec<f32>,
    vr: Vec<f32>,
    queue: VecDeque<Strike>,
    damps: Vec<(u64, u32)>,
    wait_from: Option<u64>,
    max_wait: u64,
    max_starts: usize,
    pub steals: u32,
    pub drops: u32,
    pub strikes: u32,
    frame: u64,
    n: usize,
}
impl Modal {
    pub fn new(fs: f64, voices: usize, max_block: usize) -> Self {
        Modal {
            fs, nv: voices, voices: vec![Voice::default(); voices], active_mask: 0,
            exc: vec![0.; max_block], vb: vec![0.; max_block], vl: vec![0.; max_block], vr: vec![0.; max_block],
            queue: VecDeque::with_capacity(1024), damps: Vec::with_capacity(256), wait_from: None, max_wait: 8 * 128, max_starts: 4 * voices,
            steals: 0, drops: 0, strikes: 0, frame: 0, n: 128,
        }
    }
    pub fn strike(&mut self, s: Strike) { if self.queue.len() < self.queue.capacity() { self.queue.push_back(s) } else { self.drops += 1 } }
    /// A held note rings for its length, then a damper takes it off over 60 ms.
    pub fn damp(&mut self, at: u64, key: u32) { if self.damps.len() < self.damps.capacity() { self.damps.push((at, key)) } }
    pub fn panic(&mut self) { self.queue.clear(); self.damps.clear(); self.active_mask = 0; for v in &mut self.voices { v.on = false; v.pend = None; } }
    pub fn active(&self) -> usize {
        if self.nv <= 64 { self.active_mask.count_ones() as usize } else { self.voices.iter().filter(|v| v.on).count() }
    }
    #[inline]
    fn set_on(&mut self, vi: usize, on: bool) {
        self.voices[vi].on = on;
        if vi < 64 {
            if on { self.active_mask |= 1u64 << vi; } else { self.active_mask &= !(1u64 << vi); }
        }
    }
    fn offset(&self, s: &Strike) -> usize { (s.at as i64 - self.frame as i64).clamp(0, self.n as i64 - 1) as usize }
    fn load(&mut self, vi: usize, d: &Strike, off: usize) {
        let fs = self.fs;
        let inv_fs = 1. / fs;
        let v = &mut self.voices[vi];
        for g in &mut v.groups { g.kr = [0.; 4]; g.ki = [0.; 4]; g.xg = [0.; 4]; }
        let mut k = 0;
        for i in 0..d.n.min(MAXM) {
            if d.f[i] >= fs * 0.45 || d.f[i] <= 0. { continue; }
            let r = crate::fast_exp(-LN1000 / (d.t[i].max(0.01) * fs));
            let turns = d.f[i] * inv_fs;
            let g = k >> 2;
            let l = k & 3;
            v.groups[g].kr[l] = (r * crate::fast_cos_turns(turns)) as f32;
            v.groups[g].ki[l] = (r * crate::fast_sin_turns(turns)) as f32;
            v.groups[g].xg[l] = (d.g[i] * d.amp) as f32;
            k += 1;
        }
        for rem in k..MAXM { v.groups[rem >> 2].zr[rem & 3] = 0.; v.groups[rem >> 2].zi[rem & 3] = 0.; }
        v.ng = (k + 3) >> 2;
        let len = ((if d.contact != 0. { d.contact } else { 0.002 }) * fs).round().max(8.) as usize;
        v.c_len = len; v.c_n = len;
        let p = d.pan.clamp(-1., 1.);
        let turns = (p + 1.) * 0.125;
        v.pl_t = crate::fast_cos_turns(turns) as f32;
        v.pr_t = crate::fast_sin_turns(turns) as f32;
        v.dl = off;
        v.snd = d.sends;
    }
    /// false: every voice is already fading out, so the strike has to wait.
    fn start(&mut self, d: &mut Strike) -> bool {
        let off = self.offset(d);
        for vi in 0..self.nv {
            let v = &self.voices[vi];
            if v.on && v.key == d.key && v.fade == 0. { self.strikes += 1; self.load(vi, d, off); return true; }
        }
        let free = (0..self.nv).find(|&vi| !self.voices[vi].on);
        let poly = (8. / (8f64).max(self.active() as f64 + 1.)).sqrt();
        match free {
            None => {
                let mut best = None; let mut be = f32::INFINITY;
                for vi in 0..self.nv {
                    let v = &self.voices[vi];
                    if v.fade == 0. && v.e < be { be = v.e; best = Some(vi); }
                }
                let Some(b) = best else { return false };
                self.strikes += 1; d.amp *= poly; self.steals += 1;
                let v = &mut self.voices[b];
                v.fade = 1.; v.fade_step = 1. / 96.; v.pend = Some(*d); true
            }
            Some(f) => { self.strikes += 1; d.amp *= poly; self.begin(f, d, off); true }
        }
    }
    fn begin(&mut self, vi: usize, d: &Strike, off: usize) {
        {
            let v = &mut self.voices[vi];
            for g in &mut v.groups { g.zr = [0.; 4]; g.zi = [0.; 4]; }
            v.key = d.key; v.fade = 0.; v.pend = None;
        }
        self.set_on(vi, true);
        self.load(vi, d, off);
        let fs = self.fs;
        let v = &mut self.voices[vi];
        v.pl = v.pl_t; v.pr = v.pr_t;
        let a = d.attack;
        if a > 0.002 { v.env = 0.; v.env_step = (1. / (a * fs)) as f32; } else { v.env = 1.; v.env_step = 0.; }
    }
    fn render_voice(v: &mut Voice, exc: &mut [f32], vb: &mut [f32], n: usize, out_l: &mut [f32], out_r: &mut [f32]) -> Option<Strike> {
        let exc = &mut exc[..n];
        let vb = &mut vb[..n];
        let out_l = &mut out_l[..n];
        let out_r = &mut out_r[..n];
        let ng = v.ng.min(GROUPS);
        let mut c_n = v.c_n;
        let c_len = v.c_len;
        let exciting = c_n > 0;
        let mut delay = v.dl;
        let e = if exciting {
            let norm = (2. / c_len as f64) as f32;
            let inv_clen = 1. / c_len as f64;
            let (dsn, dcs) = (crate::fast_sin_turns(inv_clen), crate::fast_cos_turns(inv_clen));
            let ph0 = (c_len - c_n) as f64 * inv_clen + 0.5 * inv_clen;
            let (mut sn, mut cs) = (crate::fast_sin_turns(ph0), crate::fast_cos_turns(ph0));
            for s in 0..n {
                if delay > 0 {
                    exc[s] = 0.; delay -= 1;
                } else if c_n > 0 {
                    exc[s] = ((1. - cs) * 0.5) as f32 * norm;
                    let ncs = crate::fmadd(cs, dcs, -sn * dsn);
                    let nsn = crate::fmadd(sn, dcs, cs * dsn);
                    cs = ncs; sn = nsn;
                    c_n -= 1;
                } else {
                    exc[s] = 0.;
                }
            }
            v.c_n = c_n; v.dl = delay;
            step_modes_exciting(&mut v.groups, ng, exc, vb)
        } else {
            // Skip silent individual modes and silent 4-mode groups (below -110 dB)
            let mut mask = 0u8;
            for g in 0..ng {
                let mg = &mut v.groups[g];
                let mut ge = 0f32;
                for l in 0..4 {
                    let ml = crate::fmadd32(mg.zr[l], mg.zr[l], mg.zi[l] * mg.zi[l]);
                    if ml <= 1e-11 { mg.zr[l] = 0.; mg.zi[l] = 0.; } else { ge += ml; }
                }
                if ge > 1e-11 { mask |= 1u8 << g; }
            }
            if mask == 0 {
                v.e = 0.;
                if v.fade > 0. {
                    v.fade = (v.fade - v.fade_step * n as f32).max(1e-9);
                    if v.fade <= 1e-9 { v.on = false; v.fade = 0.; return v.pend.take(); }
                } else {
                    v.on = false;
                }
                return None;
            }
            step_modes_steady(&mut v.groups, mask, vb)
        };

        let (mut env, mut es, mut fl, mut pl, mut pr) = (v.env, v.env_step, v.fade, v.pl, v.pr);
        let fstep = v.fade_step;
        let dl = (v.pl_t - pl) / n as f32;
        let dr = (v.pr_t - pr) / n as f32;
        if es == 0. && fl == 0. && dl == 0. && dr == 0. {
            let gl = pl * env;
            let gr = pr * env;
            for s in 0..n {
                let x = vb[s];
                out_l[s] = crate::fmadd32(x, gl, out_l[s]);
                out_r[s] = crate::fmadd32(x, gr, out_r[s]);
            }
        } else {
            for s in 0..n {
                if es > 0. { env += es; if env >= 1. { env = 1.; es = 0.; } }
                let mut g = env;
                if fl > 0. { fl = (fl - fstep).max(1e-9); g *= if fl <= 1e-9 { 0. } else { fl }; }
                pl += dl; pr += dr;
                let x = vb[s] * g;
                out_l[s] = crate::fmadd32(x, pl, out_l[s]);
                out_r[s] = crate::fmadd32(x, pr, out_r[s]);
            }
        }
        v.pl = pl; v.pr = pr; v.env = env; v.env_step = es; v.e = e;
        if fl > 0. {
            v.fade = fl;
            if fl <= 1e-9 {
                v.on = false; v.fade = 0.;
                return v.pend.take();
            }
        } else if !exciting && c_n == 0 && e < 1e-11 {
            v.on = false;
        }
        None
    }
    /// One block: strikes due, damps, then every voice into dry (added), and into the field slots by its sends.
    pub(crate) fn process(&mut self, frame: u64, n: usize, dry_l: &mut [f32], dry_r: &mut [f32], aux: &mut Aux) -> usize {
        self.frame = frame; self.n = n;
        let end = frame + n as u64;
        // due strikes in the order they came (one sent ahead for a later block waits in place)
        let mut starts = 0; let mut i = 0;
        while starts < self.max_starts && i < self.queue.len() {
            let mut d = self.queue[i];
            if d.at >= end { i += 1; continue; }
            starts += 1;
            if !self.start(&mut d) {
                let wf = *self.wait_from.get_or_insert(frame);
                if frame - wf < self.max_wait { break; }
                self.strikes += 1; self.drops += 1;
            }
            self.wait_from = None; self.queue.remove(i);
        }
        if !self.damps.is_empty() {
            let mut i = 0;
            while i < self.damps.len() {
                let (at, key) = self.damps[i];
                if at >= end { i += 1; continue; }
                let fstep = (1. / (self.fs * 0.06)) as f32;
                for v in &mut self.voices {
                    if v.on && v.key == key && v.fade == 0. { v.fade = 1.; v.fade_step = fstep; v.pend = None; }
                }
                self.damps.swap_remove(i);
            }
        }
        let mut voices = 0;
        if self.nv <= 64 {
            let mut mask = self.active_mask;
            while mask != 0 {
                let vi = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                voices += 1;
                self.render_one(vi, n, dry_l, dry_r, aux);
            }
        } else {
            for vi in 0..self.nv {
                if !self.voices[vi].on { continue; }
                voices += 1;
                self.render_one(vi, n, dry_l, dry_r, aux);
            }
        }
        voices
    }
    #[inline]
    fn render_one(&mut self, vi: usize, n: usize, dry_l: &mut [f32], dry_r: &mut [f32], aux: &mut Aux) {
        let sd = self.voices[vi].snd;
        if !sd.any() && sd.dry == 1. && sd.tap == crate::tap::NO_TAP {
            let pend = Self::render_voice(&mut self.voices[vi], &mut self.exc, &mut self.vb, n, dry_l, dry_r);
            if !self.voices[vi].on && vi < 64 { self.active_mask &= !(1u64 << vi); }
            if let Some(d) = pend {
                let off = self.offset(&d);
                self.begin(vi, &d, off);
                let _ = Self::render_voice(&mut self.voices[vi], &mut self.exc, &mut self.vb, n, dry_l, dry_r);
                if !self.voices[vi].on && vi < 64 { self.active_mask &= !(1u64 << vi); }
            }
            return;
        }
        self.vl[..n].fill(0.); self.vr[..n].fill(0.);
        let pend = Self::render_voice(&mut self.voices[vi], &mut self.exc, &mut self.vb, n, &mut self.vl, &mut self.vr);
        if !self.voices[vi].on && vi < 64 { self.active_mask &= !(1u64 << vi); }
        if let Some(d) = pend {
            let off = self.offset(&d);
            self.begin(vi, &d, off);
            let _ = Self::render_voice(&mut self.voices[vi], &mut self.exc, &mut self.vb, n, &mut self.vl, &mut self.vr);
            if !self.voices[vi].on && vi < 64 { self.active_mask &= !(1u64 << vi); }
        }
        let vl = &self.vl[..n];
        let vr = &self.vr[..n];
        for s in 0..n {
            dry_l[s] = crate::fmadd32(vl[s], sd.dry, dry_l[s]);
            dry_r[s] = crate::fmadd32(vr[s], sd.dry, dry_r[s]);
        }
        aux.taps.add(sd.tap, 0, vl, vr);
        for k in 0..FIELD_SLOTS {
            let a = sd.amt[k];
            if a == 0. { continue; }
            let (al, ar) = aux.take(k);
            for s in 0..n {
                al[s] = crate::fmadd32(vl[s], a, al[s]);
                ar[s] = crate::fmadd32(vr[s], a, ar[s]);
            }
        }
    }
}
