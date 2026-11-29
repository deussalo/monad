//! The fields (field.worklet.js): an effect send for every FX field on the stage. Each slot runs its field's effect
//! (delay, reverb or distortion) on what the voices sent it; the slots are summed to one stereo return. Where in the
//! field the latest sounds were struck (q: 0 at the rim, 1 at the centre) bends the effect's parameters, by as much as
//! the field is diffuse.

use crate::verb::{Verb, VerbParams, V_COLOR, V_DECAY, V_MODE, V_PREDELAY, V_SIZE, V_WET};
use crate::{Aux, FIELD_SLOTS};
use serde_json::Value;
use std::f64::consts::TAU;

pub const FIELD_MODES: [&str; 3] = ["delay", "reverb", "dist"];
pub const FIELD_SYNCS: [(&str, f64); 7] = [("1/16", 0.25), ("1/8", 0.5), ("1/8.", 0.75), ("1/4", 1.), ("1/4.", 1.5), ("1/2", 2.), ("1/2.", 3.)];
pub const FIELD_DIST_KINDS: [&str; 4] = ["tube", "fold", "fuzz", "crush"];

/// A field's effect, as fieldParams() posts it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldParams {
    /// 0 delay, 1 reverb, 2 dist
    pub mode: u8,
    pub diffuse: f64,
    pub level: f64,
    /// tempo-locked delay time in beats, or None for the free time
    pub sync: Option<f64>,
    pub time: f64,
    pub fb: f64,
    pub tone: f64,
    pub ping: bool,
    pub size: f64,
    pub decay: f64,
    pub predelay: f64,
    /// index into FIELD_DIST_KINDS
    pub kind: u8,
    pub drive: f64,
    pub verb_mode: u8,
    pub verb_color: u8,
}
impl Default for FieldParams {
    /// FIELD_DEFAULT
    fn default() -> Self {
        FieldParams { mode: 0, diffuse: 0.5, level: 0.8, sync: Some(0.75), time: 0.375, fb: 0.45, tone: 0.5, ping: true, size: 0.6, decay: 2.5, predelay: 10.,
            kind: 0, drive: 0.5, verb_mode: 0, verb_color: 2 }
    }
}
impl FieldParams {
    /// From a saved field (its keys as the save has them: mode, sync 'free' or a division, verbMode, ...).
    pub fn from_json(j: &Value) -> Self {
        let mut p = Self::default();
        let num = |k: &str| j.get(k).map(crate::patch::js_num).filter(|x| x.is_finite());
        if let Some(m) = j.get("mode").and_then(|v| v.as_str()).and_then(|m| FIELD_MODES.iter().position(|x| *x == m)) { p.mode = m as u8; }
        if let Some(s) = j.get("sync") { p.sync = s.as_str().and_then(|s| FIELD_SYNCS.iter().find(|x| x.0 == s)).map(|x| x.1); }
        if let Some(x) = num("diffuse") { p.diffuse = x; } if let Some(x) = num("level") { p.level = x; } if let Some(x) = num("time") { p.time = x; }
        if let Some(x) = num("fb") { p.fb = x; } if let Some(x) = num("tone") { p.tone = x; } if let Some(v) = j.get("ping") { p.ping = crate::patch::js_truthy(v); }
        if let Some(x) = num("size") { p.size = x; } if let Some(x) = num("decay") { p.decay = x; } if let Some(x) = num("predelay") { p.predelay = x; }
        if let Some(x) = num("drive") { p.drive = x; }
        if let Some(k) = j.get("kind").and_then(|v| v.as_str()).and_then(|m| FIELD_DIST_KINDS.iter().position(|x| *x == m)) { p.kind = k as u8; }
        if let Some(x) = num("verbMode") { p.verb_mode = x.clamp(0., 19.) as u8; } if let Some(x) = num("verbColor") { p.verb_color = x.clamp(0., 2.) as u8; }
        p
    }
}

struct Slot {
    p: Option<FieldParams>, mode: i32, q: f64, tq: f64, pub k: f64, quiet: f64,
    dl: Vec<f32>, dr: Vec<f32>, d_dirty: bool, dw: usize, d_t: f64, dlp: [f64; 2], dhp: [f64; 2],
    verb: Option<Box<Verb>>, verb_fresh: bool, dz: [f64; 4], crush: [f64; 2], crush_n: u64, tl: Vec<f32>, tr: Vec<f32>,
}

pub struct Fields {
    fs: f64, slots: Vec<Slot>, verbs: Vec<Box<Verb>>, hits: Vec<(u64, usize, f64, f64)>, zero: Vec<f32>, pub bpm: f64,
    gq_n: usize, gq: f64, d_hc: f64, d_gt: f64, dist_hc: f64,
}
impl Fields {
    pub fn new(fs: f64, verbs: usize, max_block: usize) -> Self {
        // On Web (wasm32), defer 1.2 MB/slot delay buffers until a delay field is configured (saves ~10 MB at startup).
        #[cfg(target_arch = "wasm32")]
        let n = 0usize;
        #[cfg(not(target_arch = "wasm32"))]
        let n = (fs * 3.2).ceil() as usize;
        Fields {
            fs,
            slots: (0..FIELD_SLOTS).map(|_| Slot { p: None, mode: -1, q: 0.5, tq: 0.5, k: 0., quiet: 1e9, dl: vec![0.; n], dr: vec![0.; n], d_dirty: false, dw: 0, d_t: -1.,
                dlp: [0.; 2], dhp: [0.; 2], verb: None, verb_fresh: false, dz: [0.; 4], crush: [0.; 2], crush_n: 0, tl: vec![0.; max_block], tr: vec![0.; max_block] }).collect(),
            verbs: (0..verbs).map(|_| Box::new(Verb::new(fs, &VerbParams::default()))).collect(),
            hits: Vec::with_capacity(512), zero: vec![0.; max_block], bpm: 120.,
            gq_n: 0, gq: 0., d_hc: 1. - (-TAU * 90. / fs).exp(), d_gt: 1. - (-1. / (fs * 0.12)).exp(), dist_hc: 1. - (-TAU * 25. / fs).exp(),
        }
    }
    fn verb_params(p: &FieldParams, k: f64) -> [(usize, f64); 6] {
        [(V_MODE, p.verb_mode as f64), (V_COLOR, p.verb_color as f64), (V_WET, 1.), (V_SIZE, (p.size + 0.35 * k).clamp(0., 1.)),
            (V_DECAY, (p.decay * crate::fast_exp2(1.3 * k)).max(0.2)), (V_PREDELAY, (p.predelay * (1. - 0.6 * k)).max(0.))]
    }
    /// A field's effect for a slot, or None: the slot is free.
    pub fn set(&mut self, slot: usize, p: Option<FieldParams>) {
        let Some(s) = self.slots.get_mut(slot) else { return };
        match p {
            None => { s.p = None; if let Some(v) = s.verb.take() { self.verbs.push(v); } }
            Some(p) => {
                let m = p.mode.min(2) as i32;
                if m == 0 && s.dl.is_empty() {
                    let n = (self.fs * 3.2).ceil() as usize;
                    s.dl = vec![0.; n]; s.dr = vec![0.; n];
                }
                if m == 1 && s.verb.is_none() {
                    let v = self.verbs.pop().unwrap_or_else(|| Box::new(Verb::new(self.fs, &VerbParams::default())));
                    s.verb = Some(v);
                    s.verb_fresh = true;
                }
                if m != s.mode {
                    s.mode = m; if s.d_dirty { s.dl.fill(0.); s.dr.fill(0.); s.d_dirty = false; } s.d_t = -1.; s.dz = [0.; 4]; s.crush = [0.; 2]; s.crush_n = 0;
                    if m != 1 { if let Some(v) = s.verb.take() { self.verbs.push(v); } }
                    else if s.verb.is_some() { s.verb_fresh = true; }
                }
                s.p = Some(p);
            }
        }
    }
    /// A sound struck in a field at frame `at`: q (0 rim .. 1 centre) and how much was sent.
    pub fn hit(&mut self, at: u64, slot: usize, q: f64, amt: f64) { if self.hits.len() < self.hits.capacity() { self.hits.push((at, slot, q, amt)); } }
    /// Where each slot's parameters are now (0 at the rim, 1 at the centre), for the stage's ring.
    pub fn focus(&self, slot: usize) -> Option<f64> { self.slots.get(slot).filter(|s| s.p.is_some()).map(|s| s.q) }

    pub(crate) fn process(&mut self, frame: u64, n: usize, aux: &Aux, out_l: &mut [f32], out_r: &mut [f32]) {
        let end = frame + n as u64;
        let mut i = 0;
        while i < self.hits.len() {
            let (at, k, q, a) = self.hits[i];
            if at < end { if let Some(s) = self.slots.get_mut(k) { s.tq += a.clamp(0.35, 1.) * (q - s.tq); } self.hits.swap_remove(i); } else { i += 1; }
        }
        let fs = self.fs; let bpm = self.bpm;
        if self.gq_n != n { self.gq_n = n; self.gq = 1. - crate::fast_exp(-(n as f64) / (fs * 0.06)); }
        let gq = self.gq; let (d_hc, d_gt, dist_hc) = (self.d_hc, self.d_gt, self.dist_hc);
        for k in 0..FIELD_SLOTS {
            let s = &mut self.slots[k];
            let Some(p) = s.p else { continue };
            let (inl, inr): (&[f32], &[f32]) = if aux.used[k] { (&aux.l[k][..n], &aux.r[k][..n]) } else { (&self.zero[..n], &self.zero[..n]) };
            let mut in_e = 0.; let mut j = 0; while j < n { in_e += (inl[j].abs() + inr[j].abs()) as f64; j += 4; }
            if in_e > 1e-7 { s.quiet = 0.; } else { s.quiet += n as f64; }
            let sync_t = p.sync.map_or(0., |b| 60. / bpm * b);
            let tail = match s.mode {
                0 => (if sync_t > 0. { sync_t } else if p.time != 0. { p.time } else { 0.4 }) * (4. + 30. * p.fb) * fs,
                1 => (if p.decay != 0. { p.decay } else { 2.5 }) * 2.5 * fs + fs,
                _ => 0.05 * fs,
            };
            if s.quiet > tail { continue; }
            s.q += (s.tq - s.q) * gq;
            let d = p.diffuse.clamp(0., 1.); let kk = d * (2. * s.q - 1.); s.k = kk; let lv = p.level;
            match s.mode {
                0 => delay(s, &p, kk, inl, inr, out_l, out_r, n, bpm, lv, fs, d_hc, d_gt),
                1 => {
                    if s.verb.is_none() { s.verb = self.verbs.pop(); s.verb_fresh = true; }
                    let Some(v) = s.verb.as_mut() else { continue };
                    let vp = Self::verb_params(&p, kk);
                    if s.verb_fresh { s.verb_fresh = false; let mut q = VerbParams::default(); for (i, x) in vp { q.0[i] = x; } v.clear(&q); }
                    else { for (i, x) in vp { v.set_one(i, x); } }
                    s.tl[..n].fill(0.); s.tr[..n].fill(0.);
                    v.process(inl, inr, &mut s.tl[..n], &mut s.tr[..n], n);
                    let lvf = lv as f32;
                    for j in 0..n { out_l[j] += s.tl[j] * lvf; out_r[j] += s.tr[j] * lvf; }
                }
                _ => dist(s, &p, kk, inl, inr, out_l, out_r, n, lv, fs, dist_hc),
            }
        }
    }
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
unsafe fn pade76_tanh_x2(x: core::arch::wasm32::v128) -> core::arch::wasm32::v128 {
    use core::arch::wasm32::*;
    let x2 = f64x2_mul(x, x);
    let num = f64x2_mul(
        x,
        f64x2_add(
            f64x2_mul(
                f64x2_add(f64x2_mul(f64x2_add(x2, f64x2_splat(378.0)), x2), f64x2_splat(17_325.0)),
                x2,
            ),
            f64x2_splat(135_135.0),
        ),
    );
    let den = f64x2_add(
        f64x2_mul(
            f64x2_add(
                f64x2_mul(f64x2_add(f64x2_mul(f64x2_splat(28.0), x2), f64x2_splat(3_150.0)), x2),
                f64x2_splat(62_370.0),
            ),
            x2,
        ),
        f64x2_splat(135_135.0),
    );
    f64x2_div(num, den)
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
unsafe fn fast_tanh_x2(x: core::arch::wasm32::v128) -> core::arch::wasm32::v128 {
    use core::arch::wasm32::*;
    let ax = f64x2_abs(x);
    if u64x2_all_true(f64x2_le(ax, f64x2_splat(2.5))) {
        return pade76_tanh_x2(x);
    }
    let xc = f64x2_min(f64x2_max(x, f64x2_splat(-10.0)), f64x2_splat(10.0));
    let t = pade76_tanh_x2(f64x2_mul(f64x2_splat(0.25), xc));
    let one = f64x2_splat(1.0);
    let two = f64x2_splat(2.0);
    let t = f64x2_div(f64x2_mul(two, t), f64x2_add(f64x2_mul(t, t), one));
    f64x2_div(f64x2_mul(two, t), f64x2_add(f64x2_mul(t, t), one))
}

/// A tape-ish delay: its length glides, so where the strikes fall bends the echoes' pitch as they move.
#[allow(clippy::too_many_arguments)]
fn delay(s: &mut Slot, p: &FieldParams, k: f64, inl: &[f32], inr: &[f32], l: &mut [f32], r: &mut [f32], n: usize, bpm: f64, lv: f64, fs: f64, hc: f64, g_t: f64) {
    let nn = s.dl.len();
    assert!(nn >= 4 && s.dr.len() == nn && n <= inl.len() && n <= inr.len() && n <= l.len() && n <= r.len());
    let nnf = nn as f64;
    s.d_dirty = true;
    let t0 = match p.sync { Some(b) if b > 0. => 60. / bpm * b, _ => (if p.time != 0. { p.time } else { 0.375 }).max(0.02) };
    let t = (t0 * crate::fast_exp2(0.5 * k) * fs).max(8.).min((nn - 4) as f64);
    if s.d_t < 0. { s.d_t = t; }
    let fb = (p.fb + 0.25 * k).clamp(0., 0.95); let tone = (p.tone - 0.25 * k).clamp(0., 1.);
    let lc = 1. - crate::fast_exp(-TAU * (0.45 * fs).min(500. * crate::fast_exp2(tone * 5.)) / fs);
    let (mut w, mut d_t) = (s.dw, s.d_t);
    let [mut l1, mut l2] = s.dlp;
    let [mut h1, mut h2] = s.dhp;
    let ping = p.ping;
    let steady = (t - d_t).abs() < 1e-9;
    let dl = &mut s.dl;
    let dr = &mut s.dr;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let v_lc = f64x2_splat(lc);
        let v_hc = f64x2_splat(hc);
        let v_fb = f64x2_splat(fb);
        let v_lv = f64x2_splat(lv);
        let mut v_lp = f64x2(l1, l2);
        let mut v_hp = f64x2(h1, h2);
        if steady {
            d_t = t;
            let mut pos = w as f64 - d_t;
            if pos < 0. { pos += nnf; }
            let mut a = pos as usize;
            let f = pos - a as f64;
            if a >= nn { a = 0; }
            let mut b = if a + 1 == nn { 0 } else { a + 1 };
            let v_f = f64x2_splat(f);
            if ping {
                for j in 0..n {
                    let v0 = f64x2(*dl.get_unchecked(a) as f64, *dr.get_unchecked(a) as f64);
                    let v1 = f64x2(*dl.get_unchecked(b) as f64, *dr.get_unchecked(b) as f64);
                    let y = f64x2_add(v0, f64x2_mul(f64x2_sub(v1, v0), v_f));
                    v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                    v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                    let e = fast_tanh_x2(f64x2_mul(f64x2_sub(v_lp, v_hp), v_fb));
                    let m = (*inl.get_unchecked(j) + *inr.get_unchecked(j)) as f64 * 0.5;
                    *dl.get_unchecked_mut(w) = (m + f64x2_extract_lane::<1>(e)) as f32;
                    *dr.get_unchecked_mut(w) = f64x2_extract_lane::<0>(e) as f32;
                    let yo = f64x2_mul(y, v_lv);
                    *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(yo) as f32;
                    *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(yo) as f32;
                    w = if w + 1 == nn { 0 } else { w + 1 };
                    a = b;
                    b = if b + 1 == nn { 0 } else { b + 1 };
                }
            } else {
                for j in 0..n {
                    let v0 = f64x2(*dl.get_unchecked(a) as f64, *dr.get_unchecked(a) as f64);
                    let v1 = f64x2(*dl.get_unchecked(b) as f64, *dr.get_unchecked(b) as f64);
                    let y = f64x2_add(v0, f64x2_mul(f64x2_sub(v1, v0), v_f));
                    v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                    v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                    let e = fast_tanh_x2(f64x2_mul(f64x2_sub(v_lp, v_hp), v_fb));
                    *dl.get_unchecked_mut(w) = (*inl.get_unchecked(j) as f64 + f64x2_extract_lane::<0>(e)) as f32;
                    *dr.get_unchecked_mut(w) = (*inr.get_unchecked(j) as f64 + f64x2_extract_lane::<1>(e)) as f32;
                    let yo = f64x2_mul(y, v_lv);
                    *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(yo) as f32;
                    *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(yo) as f32;
                    w = if w + 1 == nn { 0 } else { w + 1 };
                    a = b;
                    b = if b + 1 == nn { 0 } else { b + 1 };
                }
            }
        } else if ping {
            for j in 0..n {
                d_t = crate::fmadd(t - d_t, g_t, d_t);
                let mut pos = w as f64 - d_t;
                if pos < 0. { pos += nnf; }
                let mut a = pos as usize;
                let f = pos - a as f64;
                if a >= nn { a = 0; }
                let b = if a + 1 == nn { 0 } else { a + 1 };
                let v0 = f64x2(*dl.get_unchecked(a) as f64, *dr.get_unchecked(a) as f64);
                let v1 = f64x2(*dl.get_unchecked(b) as f64, *dr.get_unchecked(b) as f64);
                let y = f64x2_add(v0, f64x2_mul(f64x2_sub(v1, v0), f64x2_splat(f)));
                v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                let e = fast_tanh_x2(f64x2_mul(f64x2_sub(v_lp, v_hp), v_fb));
                let m = (*inl.get_unchecked(j) + *inr.get_unchecked(j)) as f64 * 0.5;
                *dl.get_unchecked_mut(w) = (m + f64x2_extract_lane::<1>(e)) as f32;
                *dr.get_unchecked_mut(w) = f64x2_extract_lane::<0>(e) as f32;
                let yo = f64x2_mul(y, v_lv);
                *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(yo) as f32;
                *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(yo) as f32;
                w = if w + 1 == nn { 0 } else { w + 1 };
            }
        } else {
            for j in 0..n {
                d_t = crate::fmadd(t - d_t, g_t, d_t);
                let mut pos = w as f64 - d_t;
                if pos < 0. { pos += nnf; }
                let mut a = pos as usize;
                let f = pos - a as f64;
                if a >= nn { a = 0; }
                let b = if a + 1 == nn { 0 } else { a + 1 };
                let v0 = f64x2(*dl.get_unchecked(a) as f64, *dr.get_unchecked(a) as f64);
                let v1 = f64x2(*dl.get_unchecked(b) as f64, *dr.get_unchecked(b) as f64);
                let y = f64x2_add(v0, f64x2_mul(f64x2_sub(v1, v0), f64x2_splat(f)));
                v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                let e = fast_tanh_x2(f64x2_mul(f64x2_sub(v_lp, v_hp), v_fb));
                *dl.get_unchecked_mut(w) = (*inl.get_unchecked(j) as f64 + f64x2_extract_lane::<0>(e)) as f32;
                *dr.get_unchecked_mut(w) = (*inr.get_unchecked(j) as f64 + f64x2_extract_lane::<1>(e)) as f32;
                let yo = f64x2_mul(y, v_lv);
                *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(yo) as f32;
                *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(yo) as f32;
                w = if w + 1 == nn { 0 } else { w + 1 };
            }
        }
        l1 = f64x2_extract_lane::<0>(v_lp);
        l2 = f64x2_extract_lane::<1>(v_lp);
        h1 = f64x2_extract_lane::<0>(v_hp);
        h2 = f64x2_extract_lane::<1>(v_hp);
    }

    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    unsafe {
        if steady {
            d_t = t;
            let mut pos = w as f64 - d_t;
            if pos < 0. { pos += nnf; }
            let mut a = pos as usize;
            let f = pos - a as f64;
            if a >= nn { a = 0; }
            let mut b = if a + 1 == nn { 0 } else { a + 1 };
            for j in 0..n {
                let d0 = *dl.get_unchecked(a) as f64;
                let r0 = *dr.get_unchecked(a) as f64;
                let yl = crate::fmadd((*dl.get_unchecked(b) as f64) - d0, f, d0);
                let yr = crate::fmadd((*dr.get_unchecked(b) as f64) - r0, f, r0);
                l1 = crate::fmadd(yl - l1, lc, l1); l2 = crate::fmadd(yr - l2, lc, l2);
                h1 = crate::fmadd(l1 - h1, hc, h1); h2 = crate::fmadd(l2 - h2, hc, h2);
                let el = crate::fast_tanh((l1 - h1) * fb); let er = crate::fast_tanh((l2 - h2) * fb);
                if ping { let m = (*inl.get_unchecked(j) + *inr.get_unchecked(j)) as f64 * 0.5; *dl.get_unchecked_mut(w) = (m + er) as f32; *dr.get_unchecked_mut(w) = el as f32; }
                else { *dl.get_unchecked_mut(w) = (*inl.get_unchecked(j) as f64 + el) as f32; *dr.get_unchecked_mut(w) = (*inr.get_unchecked(j) as f64 + er) as f32; }
                *l.get_unchecked_mut(j) += (yl * lv) as f32; *r.get_unchecked_mut(j) += (yr * lv) as f32;
                w = if w + 1 == nn { 0 } else { w + 1 };
                a = b;
                b = if b + 1 == nn { 0 } else { b + 1 };
            }
        } else {
            for j in 0..n {
                d_t = crate::fmadd(t - d_t, g_t, d_t);
                let mut pos = w as f64 - d_t;
                if pos < 0. { pos += nnf; }
                let mut a = pos as usize;
                let f = pos - a as f64;
                if a >= nn { a = 0; }
                let b = if a + 1 == nn { 0 } else { a + 1 };
                let d0 = *dl.get_unchecked(a) as f64;
                let r0 = *dr.get_unchecked(a) as f64;
                let yl = crate::fmadd((*dl.get_unchecked(b) as f64) - d0, f, d0);
                let yr = crate::fmadd((*dr.get_unchecked(b) as f64) - r0, f, r0);
                l1 = crate::fmadd(yl - l1, lc, l1); l2 = crate::fmadd(yr - l2, lc, l2);
                h1 = crate::fmadd(l1 - h1, hc, h1); h2 = crate::fmadd(l2 - h2, hc, h2);
                let el = crate::fast_tanh((l1 - h1) * fb); let er = crate::fast_tanh((l2 - h2) * fb);
                if ping { let m = (*inl.get_unchecked(j) + *inr.get_unchecked(j)) as f64 * 0.5; *dl.get_unchecked_mut(w) = (m + er) as f32; *dr.get_unchecked_mut(w) = el as f32; }
                else { *dl.get_unchecked_mut(w) = (*inl.get_unchecked(j) as f64 + el) as f32; *dr.get_unchecked_mut(w) = (*inr.get_unchecked(j) as f64 + er) as f32; }
                *l.get_unchecked_mut(j) += (yl * lv) as f32; *r.get_unchecked_mut(j) += (yr * lv) as f32;
                w = if w + 1 == nn { 0 } else { w + 1 };
            }
        }
    }
    s.dw = w; s.d_t = d_t; s.dlp = [l1, l2]; s.dhp = [h1, h2];
}
/// Drive, shaped by its kind, then a tone low-pass and a DC block; nearer the centre drives harder and darker.
#[allow(clippy::too_many_arguments)]
fn dist(s: &mut Slot, p: &FieldParams, k: f64, inl: &[f32], inr: &[f32], l: &mut [f32], r: &mut [f32], n: usize, lv: f64, fs: f64, hc: f64) {
    assert!(n <= inl.len() && n <= inr.len() && n <= l.len() && n <= r.len());
    let kind = p.kind; let dr = (p.drive + 0.35 * k).clamp(0., 1.); let g = 1. + dr * dr * 40.;
    let inv = if kind == 2 { 1. / (g.sqrt() * g).sqrt() } else { 1. / g.sqrt() };
    let tone = (p.tone - 0.2 * k).clamp(0., 1.);
    let lc = 1. - crate::fast_exp(-TAU * (0.45 * fs).min(700. * crate::fast_exp2(tone * 4.8)) / fs);
    let [mut z0, mut z1, mut z2, mut z3] = s.dz;
    match kind {
        0 => {
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            unsafe {
                use core::arch::wasm32::*;
                let v_g = f64x2_splat(g);
                let v_bias = f64x2_splat(0.18);
                let v_dc = f64x2_splat(0.178);
                let v_inv = f64x2_splat(inv);
                let v_lc = f64x2_splat(lc);
                let v_hc = f64x2_splat(hc);
                let v_lv = f64x2_splat(lv);
                let mut v_lp = f64x2(z0, z1);
                let mut v_hp = f64x2(z2, z3);
                for j in 0..n {
                    let x = f64x2(*inl.get_unchecked(j) as f64, *inr.get_unchecked(j) as f64);
                    let y = f64x2_mul(f64x2_sub(fast_tanh_x2(f64x2_add(f64x2_mul(x, v_g), v_bias)), v_dc), v_inv);
                    v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                    v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                    let o = f64x2_mul(f64x2_sub(v_lp, v_hp), v_lv);
                    *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(o) as f32;
                    *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(o) as f32;
                }
                z0 = f64x2_extract_lane::<0>(v_lp); z1 = f64x2_extract_lane::<1>(v_lp);
                z2 = f64x2_extract_lane::<0>(v_hp); z3 = f64x2_extract_lane::<1>(v_hp);
            }
            #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
            unsafe {
                for j in 0..n {
                    let yl = (crate::fast_tanh(*inl.get_unchecked(j) as f64 * g + 0.18) - 0.178) * inv;
                    let yr = (crate::fast_tanh(*inr.get_unchecked(j) as f64 * g + 0.18) - 0.178) * inv;
                    z0 = crate::fmadd(yl - z0, lc, z0); z2 = crate::fmadd(z0 - z2, hc, z2);
                    z1 = crate::fmadd(yr - z1, lc, z1); z3 = crate::fmadd(z1 - z3, hc, z3);
                    *l.get_unchecked_mut(j) += ((z0 - z2) * lv) as f32; *r.get_unchecked_mut(j) += ((z1 - z3) * lv) as f32;
                }
            }
            s.crush_n += n as u64;
        }
        1 => {
            let g6 = g * 0.6;
            for j in 0..n {
                let yl = crate::fast_sin_rad(inl[j] as f64 * g6) * inv;
                let yr = crate::fast_sin_rad(inr[j] as f64 * g6) * inv;
                z0 = crate::fmadd(yl - z0, lc, z0); z2 = crate::fmadd(z0 - z2, hc, z2);
                z1 = crate::fmadd(yr - z1, lc, z1); z3 = crate::fmadd(z1 - z3, hc, z3);
                l[j] += ((z0 - z2) * lv) as f32; r[j] += ((z1 - z3) * lv) as f32;
            }
            s.crush_n += n as u64;
        }
        2 => {
            let g15 = g * 1.5;
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            unsafe {
                use core::arch::wasm32::*;
                let v_g = f64x2_splat(g15);
                let v_lo = f64x2_splat(-1.0);
                let v_hi = f64x2_splat(1.0);
                let v_inv = f64x2_splat(inv);
                let v_lc = f64x2_splat(lc);
                let v_hc = f64x2_splat(hc);
                let v_lv = f64x2_splat(lv);
                let mut v_lp = f64x2(z0, z1);
                let mut v_hp = f64x2(z2, z3);
                for j in 0..n {
                    let x = f64x2(*inl.get_unchecked(j) as f64, *inr.get_unchecked(j) as f64);
                    let y = f64x2_mul(f64x2_min(f64x2_max(f64x2_mul(x, v_g), v_lo), v_hi), v_inv);
                    v_lp = f64x2_add(v_lp, f64x2_mul(f64x2_sub(y, v_lp), v_lc));
                    v_hp = f64x2_add(v_hp, f64x2_mul(f64x2_sub(v_lp, v_hp), v_hc));
                    let o = f64x2_mul(f64x2_sub(v_lp, v_hp), v_lv);
                    *l.get_unchecked_mut(j) += f64x2_extract_lane::<0>(o) as f32;
                    *r.get_unchecked_mut(j) += f64x2_extract_lane::<1>(o) as f32;
                }
                z0 = f64x2_extract_lane::<0>(v_lp); z1 = f64x2_extract_lane::<1>(v_lp);
                z2 = f64x2_extract_lane::<0>(v_hp); z3 = f64x2_extract_lane::<1>(v_hp);
            }
            #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
            for j in 0..n {
                let yl = (inl[j] as f64 * g15).clamp(-1., 1.) * inv;
                let yr = (inr[j] as f64 * g15).clamp(-1., 1.) * inv;
                z0 = crate::fmadd(yl - z0, lc, z0); z2 = crate::fmadd(z0 - z2, hc, z2);
                z1 = crate::fmadd(yr - z1, lc, z1); z3 = crate::fmadd(z1 - z3, hc, z3);
                l[j] += ((z0 - z2) * lv) as f32; r[j] += ((z1 - z3) * lv) as f32;
            }
            s.crush_n += n as u64;
        }
        _ => {
            let hold = 1 + (dr * 20.) as u64;
            let bits = crate::fast_exp2(15. - dr * 12.);
            let inv_bits = 1. / bits;
            let g3 = g * 0.3;
            for j in 0..n {
                if s.crush_n % hold == 0 {
                    s.crush[0] = crate::params::js_round(crate::fast_tanh(inl[j] as f64 * g3) * bits) * inv_bits;
                    s.crush[1] = crate::params::js_round(crate::fast_tanh(inr[j] as f64 * g3) * bits) * inv_bits;
                }
                let yl = s.crush[0] * 0.6; let yr = s.crush[1] * 0.6;
                z0 = crate::fmadd(yl - z0, lc, z0); z2 = crate::fmadd(z0 - z2, hc, z2);
                z1 = crate::fmadd(yr - z1, lc, z1); z3 = crate::fmadd(z1 - z3, hc, z3);
                l[j] += ((z0 - z2) * lv) as f32; r[j] += ((z1 - z3) * lv) as f32;
                s.crush_n += 1;
            }
        }
    }
    s.dz = [z0, z1, z2, z3];
}
