//! Keylock: a deck's sound at the stylus's speed but at its own pitch (or the deck's pitch setting), whatever the
//! disc's speed. A phase vocoder driven by the playhead, not a stream: every HOP output frames one grain is made,
//! centred on where the stylus will be at the grain's middle (so it never lags or drifts from the disc), read from
//! the loop at the pitch's step about there. Its phases are carried from grain to grain by phase-gradient heap
//! integration (Průša & Holighaus), loudest bins first through an O(1) bucket queue, on the mid; each channel keeps
//! its own magnitude and its offset from the mid. A grain that holds a strong attack reads at speed 1 about it and
//! takes its phases as analysed, so drums come out crisp rather than smeared.
//!
//! Everything is allocated in `new` (off the audio thread); `tick` allocates nothing.

use crate::onset::Onset;
use realfft::num_complex::Complex32 as C;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::f32::consts::PI;
use std::sync::Arc;

/// An attack locks a grain only if it rises at least this much above 1.5 kHz (nepers): drum hits and consonants, not
/// a chord's beating or a vowel's glide.
pub const HF_LOCK: f32 = 1.0;

/// Round to nearest without libm.
#[inline]
fn rnd(x: f32) -> f32 { (x + if x >= 0. { 0.5 } else { -0.5 }) as i32 as f32 }
/// atan2 to about 1e-5 rad, without libm.
#[inline]
fn fast_atan2(y: f32, x: f32) -> f32 {
    let (ax, ay) = (x.abs(), y.abs());
    let (mn, mx) = if ax < ay { (ax, ay) } else { (ay, ax) };
    if mx == 0. { return 0. }
    let a = mn / mx;
    let s = a * a;
    let mut r = ((-0.046_496_475 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
    if ay > ax { r = std::f32::consts::FRAC_PI_2 - r }
    if x < 0. { r = PI - r }
    if y < 0. { -r } else { r }
}
/// (sin, cos) of a phase in about [-4π, 4π], to about 1e-6.
#[inline]
fn fast_sin_cos(p: f32) -> (f32, f32) {
    let q = rnd(p * std::f32::consts::FRAC_2_PI);
    let r = p - q * std::f32::consts::FRAC_PI_2;
    let r2 = r * r;
    let s = r * (1. + r2 * (-1. / 6. + r2 * (1. / 120. - r2 / 5040.)));
    let c = 1. + r2 * (-0.5 + r2 * (1. / 24. + r2 * (-1. / 720. + r2 / 40320.)));
    match (q as i32) & 3 { 0 => (s, c), 1 => (c, -s), 2 => (-s, -c), _ => (-c, s) }
}

/// A roughly-loudest-first queue: magnitudes in buckets of 1/16 octave below the frame's loudest, each a stack.
struct Buckets { head: Vec<u32>, next: Vec<u32>, item: Vec<u32>, used: usize, top: usize, ref_key: i32 }
const NB: usize = 320;
const NIL: u32 = u32::MAX;
const CUR: u32 = 1 << 31;
impl Buckets {
    fn new(cap: usize) -> Self { Buckets { head: vec![NIL; NB], next: vec![NIL; cap], item: vec![0; cap], used: 0, top: NB, ref_key: 0 } }
    #[inline]
    fn key(m: f32) -> i32 { (m.max(1e-30).to_bits() >> 19) as i32 }
    fn reset(&mut self, loudest: f32) { for h in self.head.iter_mut() { *h = NIL } self.used = 0; self.top = NB; self.ref_key = Self::key(loudest) }
    #[inline]
    fn push(&mut self, m: f32, e: u32) {
        if self.used >= self.item.len() { return }
        let b = ((self.ref_key - Self::key(m)).max(0) as usize).min(NB - 1);
        let i = self.used;
        self.used += 1;
        self.item[i] = e; self.next[i] = self.head[b]; self.head[b] = i as u32;
        self.top = self.top.min(b);
    }
    #[inline]
    fn pop(&mut self) -> Option<u32> {
        while self.top < NB {
            let h = self.head[self.top];
            if h != NIL { self.head[self.top] = self.next[h as usize]; return Some(self.item[h as usize]) }
            self.top += 1;
        }
        None
    }
}

pub struct Keylock {
    n: usize, h: usize,
    fwd: Arc<dyn RealToComplex<f32>>, inv: Arc<dyn ComplexToReal<f32>>,
    win: Vec<f32>, dwin: Vec<f32>, norm: f32,
    tl: Vec<f32>, tr: Vec<f32>, td: Vec<f32>,
    xl: Vec<C>, xr: Vec<C>, xd: Vec<C>, scr_f: Vec<C>, scr_i: Vec<C>,
    mag: Vec<f32>, om: Vec<f32>, pha: Vec<f32>, mag_p: Vec<f32>, om_p: Vec<f32>, phs: Vec<f32>, phs_p: Vec<f32>,
    done: Vec<bool>, bq: Buckets,
    ola: [Vec<f32>; 2], ring: usize, to_grain: usize, stagger: usize,
    /// output frames made; whether the next grain starts afresh
    t: u64, first: bool,
    /// incremental priming: remaining historical grains (4..=1 -> k=3,2,1,0) spread one per h/4 frames
    prime_rem: u8, prime_wait: usize, prime_t0: u64,
    /// the attack holding grains (its place in loop turns, unwrapped, and the output frame it sounds at), and the last
    /// one let go, so it is not taken again
    lock: Option<(f64, f64)>, last_onset: f64,
    p_last: f64,
    pub grains: u64, pub locked_grains: u64,
}

impl Keylock {
    /// For output at `fs`; `stagger` (0..1) offsets this one's grains so many decks don't all make one in one block.
    pub fn new(fs: f64, stagger: f64) -> Keylock {
        let n = if fs < 32000. { 1024 } else { 2048 };
        let h = n / 4;
        let k = n / 2 + 1;
        let mut pl = RealFftPlanner::<f32>::new();
        let (fwd, inv) = (pl.plan_fft_forward(n), pl.plan_fft_inverse(n));
        let win: Vec<f32> = (0..n).map(|j| 0.5 - 0.5 * (2. * PI * j as f32 / n as f32).cos()).collect();
        // the window's slope per sample, for each bin's reassigned frequency
        let dwin: Vec<f32> = (0..n).map(|j| PI / n as f32 * (2. * PI * j as f32 / n as f32).sin()).collect();
        let mut s2 = 0.;
        let mut j = 0;
        while j < n { s2 += win[j] * win[j]; j += h }
        let norm = 1. / (s2 * n as f32);
        let (scr_f, scr_i) = (fwd.make_scratch_vec(), inv.make_scratch_vec());
        let z = C::new(0., 0.);
        Keylock { n, h, fwd, inv, win, dwin, norm, tl: vec![0.; n], tr: vec![0.; n], td: vec![0.; n],
            xl: vec![z; k], xr: vec![z; k], xd: vec![z; k], scr_f, scr_i,
            mag: vec![0.; k], om: vec![0.; k], pha: vec![0.; k], mag_p: vec![0.; k], om_p: vec![0.; k], phs: vec![0.; k], phs_p: vec![0.; k],
            done: vec![false; k], bq: Buckets::new(2 * k + 4), ola: [vec![0.; n], vec![0.; n]], ring: 0, to_grain: 0,
            stagger: ((stagger.clamp(0., 1.) * h as f64) as usize).min(h - 1),
            t: 0, first: true, prime_rem: 4, prime_wait: 0, prime_t0: 0, lock: None, last_onset: f64::NEG_INFINITY, p_last: 0., grains: 0, locked_grains: 0 }
    }

    /// Forget the sound so far: the next tick starts afresh where the stylus is.
    pub fn reset(&mut self) {
        self.first = true; self.prime_rem = 4; self.prime_wait = 0; self.prime_t0 = 0;
        self.lock = None; self.last_onset = f64::NEG_INFINITY;
        for o in self.ola.iter_mut() { o.fill(0.) }
        self.to_grain = 0;
    }

    /// One output frame. `p`: the stylus (loop turns, unwrapped); `v`: its speed (turns per output frame); `st`: the
    /// grain's read step (turns per frame: the pitch heard); the loop's `start` and `len` (seconds), its `onsets`
    /// (seconds into the sample, in order); `read` the loop at a phase (turns).
    #[inline]
    pub fn tick(&mut self, p: f64, v: f64, st: f64, start: f64, len: f64, onsets: &[Onset], read: &impl Fn(f64) -> (f64, f64)) -> (f64, f64) {
        // a jump (a cue, a new loop): the attacks behind are free to lock again
        if (p - self.p_last).abs() > 8. * st.abs() + 1e-9 { self.lock = None; self.last_onset = f64::NEG_INFINITY }
        self.p_last = p;
        if self.prime_rem > 0 {
            if self.prime_wait == 0 {
                if self.prime_rem == 4 { self.prime_t0 = self.t; }
                let k = (self.prime_rem - 1) as usize; // 3, 2, 1, 0 in chronological order
                let elapsed = (self.t - self.prime_t0) as usize;
                let skip = k * self.h + elapsed;
                self.grain(p - v * skip as f64, v, st, start, len, onsets, read, skip);
                self.prime_rem -= 1;
                if self.prime_rem > 0 {
                    // space primes by h/4 (= 128 frames at 48 kHz) so at most 1 grain fires per audio block
                    self.prime_wait = (self.h >> 2).max(1);
                } else {
                    // next regular grain lands at t0 + h + stagger (exact hop h after k=0 at t0)
                    self.to_grain = (self.h + self.stagger).saturating_sub(elapsed).max(1);
                }
            }
            if self.prime_wait > 0 { self.prime_wait -= 1; }
        } else {
            if self.to_grain == 0 { self.grain(p, v, st, start, len, onsets, read, 0); self.to_grain = self.h }
            self.to_grain -= 1;
        }
        let r = self.ring;
        let out = (self.ola[0][r] as f64, self.ola[1][r] as f64);
        self.ola[0][r] = 0.; self.ola[1][r] = 0.;
        self.ring = if r + 1 == self.n { 0 } else { r + 1 };
        self.t += 1;
        out
    }

    /// The first strong attack (loop turns, unwrapped) in [lo, hi], past `after`.
    fn find_onset(onsets: &[Onset], start: f64, len: f64, lo: f64, hi: f64, after: f64) -> Option<f64> {
        if len <= 0. || hi < lo { return None }
        let lo = lo.max(after + 1e-9);
        let mut k = lo.floor();
        let mut tries = 0;
        while k <= hi && tries < 4 {
            // this turn's attacks, as seconds into the sample
            let (a, b) = (start + (lo - k).max(0.) * len, start + (hi - k).min(1.) * len);
            let i0 = onsets.partition_point(|o| o.t < a);
            if let Some(o) = onsets[i0..].iter().take_while(|o| o.t <= b).find(|o| o.hf >= HF_LOCK) { return Some(k + (o.t - start) / len) }
            k += 1.; tries += 1;
        }
        None
    }

    /// Make a grain centred where the stylus will be half a window from now, and add it in; `skip` frames of it are
    /// already past (a primed grain).
    fn grain(&mut self, p: f64, v: f64, st: f64, start: f64, len: f64, onsets: &[Onset], read: &impl Fn(f64) -> (f64, f64), skip: usize) {
        let (n, h) = (self.n, self.h);
        let kn = n / 2 + 1;
        let half = (n / 2) as f64;
        let tg = self.t as f64 - skip as f64;
        let tc = tg + half;
        let mut c = p + v * half;
        // an attack in the window holds the grains about it at the pitch's own speed, so it sounds as it was played
        // (forwards only: backwards an attack is a swell, nothing to keep sharp)
        let mut locked = false;
        if v > 0. && st > 0. {
            let m = n as f64 / 8.;
            if let Some((o, to)) = self.lock { if to < tg + m { self.last_onset = o; self.lock = None } }
            if self.lock.is_none() {
                if let Some(o) = Self::find_onset(onsets, start, len, c - (half - m) * v, c + (half - m) * v, self.last_onset) {
                    self.lock = Some((o, tc + (o - c) / v));
                }
            }
            if let Some((o, to)) = self.lock {
                let cl = o - (to - tc) * st;
                if (cl - c).abs() < half * st { c = cl; locked = true } else { self.last_onset = o; self.lock = None }
            }
        }
        // read the loop about c at the pitch's step: each channel windowed, and the mid by the window's slope
        for j in 0..n {
            let (l, r) = read(c + (j as f64 - half) * st);
            let (l, r) = (l as f32, r as f32);
            self.tl[j] = l * self.win[j]; self.tr[j] = r * self.win[j]; self.td[j] = 0.5 * (l + r) * self.dwin[j];
        }
        let _ = self.fwd.process_with_scratch(&mut self.tl, &mut self.xl, &mut self.scr_f);
        let _ = self.fwd.process_with_scratch(&mut self.tr, &mut self.xr, &mut self.scr_f);
        let _ = self.fwd.process_with_scratch(&mut self.td, &mut self.xd, &mut self.scr_f);
        // the mid's bins: magnitude, phase about the window's middle, and reassigned frequency (rad per frame)
        let mut top = 0f32;
        for k in 0..kn {
            let x = (self.xl[k] + self.xr[k]) * 0.5;
            let xd = self.xd[k];
            let m2 = x.norm_sqr();
            let mag = m2.sqrt();
            self.mag[k] = mag; top = top.max(mag);
            let a = fast_atan2(x.im, x.re);
            self.pha[k] = if k & 1 == 1 { a + PI } else { a };
            let bin = 2. * PI * k as f32 / n as f32;
            self.om[k] = if m2 > 1e-20 { bin - (xd.im * x.re - xd.re * x.im) / m2 } else { bin };
        }
        let tol = top * 1e-4;
        let hf = h as f32;
        if self.first || locked || top < 1e-9 {
            self.phs.copy_from_slice(&self.pha);
            if locked { self.locked_grains += 1 }
        } else {
            // the loudest known bin first: along time by its frequency (trapezoid), along frequency by the analysis's steps
            let mut left = 0usize;
            for k in 0..kn {
                if self.mag[k] < tol { self.phs[k] = self.pha[k]; self.done[k] = true } else { self.done[k] = false; left += 1 }
            }
            let loud = self.mag_p.iter().cloned().fold(top, f32::max);
            self.bq.reset(loud);
            for k in 0..kn { if !self.done[k] { self.bq.push(self.mag_p[k], k as u32) } }
            while left > 0 {
                let Some(e) = self.bq.pop() else { break };
                let k = (e & !CUR) as usize;
                if e & CUR == 0 {
                    if self.done[k] { continue }
                    self.phs[k] = self.phs_p[k] + hf * 0.5 * (self.om_p[k] + self.om[k]);
                    self.done[k] = true; left -= 1;
                    self.bq.push(self.mag[k], k as u32 | CUR);
                } else {
                    if k > 0 && !self.done[k - 1] {
                        self.phs[k - 1] = self.phs[k] + self.pha[k - 1] - self.pha[k];
                        self.done[k - 1] = true; left -= 1; self.bq.push(self.mag[k - 1], (k - 1) as u32 | CUR);
                    }
                    if k + 1 < kn && !self.done[k + 1] {
                        self.phs[k + 1] = self.phs[k] + self.pha[k + 1] - self.pha[k];
                        self.done[k + 1] = true; left -= 1; self.bq.push(self.mag[k + 1], (k + 1) as u32 | CUR);
                    }
                }
            }
            // whatever the queue dropped keeps its analysis phase
            for k in 0..kn { if !self.done[k] { self.phs[k] = self.pha[k] } }
        }
        self.first = false;
        let (phs, pha, xl, xr) = (&mut self.phs[..kn], &self.pha[..kn], &mut self.xl[..kn], &mut self.xr[..kn]);
        let inv_tau = 0.5 / PI;
        let tau = 2. * PI;
        for k in 0..kn {
            let q = phs[k];
            let wq = q - tau * rnd(q * inv_tau);
            phs[k] = wq;
            let (s, co) = fast_sin_cos(wq - pha[k]);
            let rot = C::new(co, s);
            xl[k] *= rot; xr[k] *= rot;
        }
        let norm = self.norm;
        let mask = n - 1;
        let ring = self.ring;
        let count = n.saturating_sub(skip);
        let start_o = ring & mask;
        let first_len = count.min(n - start_o);
        let second_len = count - first_len;
        let win_a = &self.win[skip..skip + first_len];
        let win_b = &self.win[skip + first_len..skip + count];
        for ch in 0..2 {
            let x = if ch == 0 { &mut self.xl } else { &mut self.xr };
            x[0].im = 0.; x[kn - 1].im = 0.;
            let _ = self.inv.process_with_scratch(x, &mut self.tl, &mut self.scr_i);
            let tl_a = &self.tl[skip..skip + first_len];
            let tl_b = &self.tl[skip + first_len..skip + count];
            let o = &mut self.ola[ch];
            let o_a = &mut o[start_o..start_o + first_len];
            for j in 0..first_len { o_a[j] += tl_a[j] * win_a[j] * norm; }
            if second_len > 0 {
                let o_b = &mut o[..second_len];
                for j in 0..second_len { o_b[j] += tl_b[j] * win_b[j] * norm; }
            }
        }
        std::mem::swap(&mut self.phs, &mut self.phs_p);
        std::mem::swap(&mut self.mag, &mut self.mag_p);
        std::mem::swap(&mut self.om, &mut self.om_p);
        self.grains += 1;
    }
}
