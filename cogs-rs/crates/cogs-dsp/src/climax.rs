//! The master's line amp (climax.js), after Pulsar Modular's P42 Climax, in spirit: an input drive into a transformer
//! whose core saturates the lows, a Class A stage that adds even harmonics, a tube-like saturation, boost-only low and
//! high shelves, and the Air band with an exciter beside it. The drive is compensated after the nonlinearities, so
//! turning it changes the colour and not the level. Everything nonlinear and the mix run at twice the sample rate.

use std::f64::consts::PI;

/// [key, label, min, max, step]
pub const CLIMAX_DEFS: [(&str, &str, f64, f64, f64); 13] = [("on", "line amp", 0., 1., 1.), ("drive", "drive dB", -6., 12., 0.1), ("sat", "saturation %", 0., 150., 1.),
    ("classA", "class A", 0., 1., 1.), ("excite", "excite", 0., 10., 0.1), ("air", "air", 0., 10., 0.1), ("airFreq", "air Hz", 5000., 16000., 100.),
    ("low", "low boost", 0., 10., 0.1), ("lowFreq", "low Hz", 40., 500., 1.), ("high", "high boost", 0., 10., 0.1), ("highFreq", "high Hz", 150., 5000., 10.),
    ("mix", "mix", 0., 1., 0.01), ("out", "out dB", -24., 6., 0.1)];
pub const CLIMAX_DEFAULT: [f64; 13] = [1., 2., 30., 1., 3., 2., 10000., 0., 80., 0., 3000., 1., 0.];
const ON: usize = 0; const DRIVE: usize = 1; const SAT: usize = 2; const CLASSA: usize = 3; const EXCITE: usize = 4; const AIR: usize = 5; const AIRF: usize = 6;
const LOW: usize = 7; const LOWF: usize = 8; const HIGH: usize = 9; const HIGHF: usize = 10; const MIX: usize = 11; const OUT: usize = 12;

/// The line amp's knobs, by CLIMAX_DEFS index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClimaxParams(pub [f64; 13]);
impl Default for ClimaxParams { fn default() -> Self { ClimaxParams(CLIMAX_DEFAULT) } }
impl ClimaxParams {
    pub fn set(&mut self, key: &str, x: f64) { if let Some(i) = CLIMAX_DEFS.iter().position(|d| d.0 == key) { if x.is_finite() { self.0[i] = x.clamp(CLIMAX_DEFS[i].2, CLIMAX_DEFS[i].3); } } }
    /// climaxIn(j): a saved line amp, clamped to its ranges; a world from before it takes the defaults.
    pub fn from_json(j: &serde_json::Value) -> Self {
        let mut p = Self::default();
        if let Some(o) = j.as_object() { for (k, v) in o { p.set(k, crate::patch::js_num(v)); } }
        p
    }
}

/// RBJ biquads, transposed direct form II; SoA stereo state (lane 0 = L, lane 1 = R).
#[derive(Clone, Copy, Default)]
pub(crate) struct Biquad { b0: f64, b1: f64, b2: f64, a1: f64, a2: f64, z0: [f64; 2], z1: [f64; 2] }
#[derive(Clone, Copy)]
pub(crate) enum Bq { Lp, Hp, Ls, Hs }
impl Biquad {
    pub fn new() -> Self { Biquad { b0: 1., ..Default::default() } }
    #[cold]
    #[inline(never)]
    pub fn set(&mut self, ty: Bq, fs: f64, f: f64, q: f64, db: f64) {
        let turns = f.min(0.49 * fs) / fs; let (c, s) = (crate::fast_cos_turns(turns), crate::fast_sin_turns(turns)); let a = crate::fast_exp10(db * 0.025);
        let (b0, b1, b2, a0, a1, a2);
        match ty {
            Bq::Lp => { let al = s / (2. * q); b0 = (1. - c) / 2.; b1 = 1. - c; b2 = b0; a0 = 1. + al; a1 = -2. * c; a2 = 1. - al; }
            Bq::Hp => { let al = s / (2. * q); b0 = (1. + c) / 2.; b1 = -(1. + c); b2 = b0; a0 = 1. + al; a1 = -2. * c; a2 = 1. - al; }
            _ => {
                let al = s / 2. * ((a + 1. / a) * (1. / q - 1.) + 2.).sqrt(); let sq = 2. * a.sqrt() * al;
                if let Bq::Ls = ty {
                    b0 = a * ((a + 1.) - (a - 1.) * c + sq); b1 = 2. * a * ((a - 1.) - (a + 1.) * c); b2 = a * ((a + 1.) - (a - 1.) * c - sq);
                    a0 = (a + 1.) + (a - 1.) * c + sq; a1 = -2. * ((a - 1.) + (a + 1.) * c); a2 = (a + 1.) + (a - 1.) * c - sq;
                } else {
                    b0 = a * ((a + 1.) + (a - 1.) * c + sq); b1 = -2. * a * ((a - 1.) + (a + 1.) * c); b2 = a * ((a + 1.) + (a - 1.) * c - sq);
                    a0 = (a + 1.) - (a - 1.) * c + sq; a1 = 2. * ((a - 1.) - (a + 1.) * c); a2 = (a + 1.) - (a - 1.) * c - sq;
                }
            }
        }
        self.b0 = b0 / a0; self.b1 = b1 / a0; self.b2 = b2 / a0; self.a1 = a1 / a0; self.a2 = a2 / a0;
    }
    #[cfg_attr(all(target_arch = "wasm32", target_feature = "simd128"), allow(dead_code))]
    #[inline(always)]
    pub fn run(&mut self, x: f64, ch: usize) -> f64 {
        let y = crate::fmadd(self.b0, x, self.z0[ch]);
        self.z0[ch] = crate::fmadd(self.b1, x, crate::fmadd(-self.a1, y, self.z1[ch]));
        self.z1[ch] = crate::fmadd(self.b2, x, -self.a2 * y);
        y
    }
    #[cfg_attr(all(target_arch = "wasm32", target_feature = "simd128"), allow(dead_code))]
    #[inline(always)]
    pub fn run_zero(&mut self, ch: usize) -> f64 {
        let y = self.z0[ch];
        self.z0[ch] = crate::fmadd(-self.a1, y, self.z1[ch]);
        self.z1[ch] = -self.a2 * y;
        y
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline(always)]
    unsafe fn run2(&mut self, x: core::arch::wasm32::v128) -> core::arch::wasm32::v128 {
        use core::arch::wasm32::*;
        let z0 = v128_load(self.z0.as_ptr() as *const v128);
        let z1 = v128_load(self.z1.as_ptr() as *const v128);
        let y = f64x2_add(f64x2_mul(f64x2_splat(self.b0), x), z0);
        let nz0 = f64x2_add(f64x2_mul(f64x2_splat(self.b1), x), f64x2_sub(z1, f64x2_mul(f64x2_splat(self.a1), y)));
        let nz1 = f64x2_sub(f64x2_mul(f64x2_splat(self.b2), x), f64x2_mul(f64x2_splat(self.a2), y));
        v128_store(self.z0.as_mut_ptr() as *mut v128, nz0);
        v128_store(self.z1.as_mut_ptr() as *mut v128, nz1);
        y
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline(always)]
    unsafe fn run_zero2(&mut self) -> core::arch::wasm32::v128 {
        use core::arch::wasm32::*;
        let y = v128_load(self.z0.as_ptr() as *const v128);
        let z1 = v128_load(self.z1.as_ptr() as *const v128);
        let nz0 = f64x2_sub(z1, f64x2_mul(f64x2_splat(self.a1), y));
        let nz1 = f64x2_mul(f64x2_splat(-self.a2), y);
        v128_store(self.z0.as_mut_ptr() as *mut v128, nz0);
        v128_store(self.z1.as_mut_ptr() as *mut v128, nz1);
        y
    }
}
const SHELF: f64 = 1.;
const INV_1_4: f64 = 1.0 / 1.4;
const INV_1_8: f64 = 1.0 / 1.8;
/// tanh, as a rational: within 2% and a fraction of the cost, flat at ±1 past 3.
/// Note: at x = ±3, x*(27 + x^2)/(27 + 9*x^2) = ±3*36/108 = ±1.0 identically.
#[cfg_attr(all(target_arch = "wasm32", target_feature = "simd128"), allow(dead_code))]
#[inline(always)]
fn ctanh(x: f64) -> f64 {
    let xc = x.clamp(-3., 3.);
    let x2 = xc * xc;
    xc * (27. + x2) / crate::fmadd(9., x2, 27.)
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
fn ctanh2(x: core::arch::wasm32::v128) -> core::arch::wasm32::v128 {
    use core::arch::wasm32::*;
    let xc = f64x2_min(f64x2_max(x, f64x2_splat(-3.0)), f64x2_splat(3.0));
    let x2 = f64x2_mul(xc, xc);
    let c27 = f64x2_splat(27.0);
    f64x2_div(f64x2_mul(xc, f64x2_add(c27, x2)), f64x2_add(c27, f64x2_mul(f64x2_splat(9.0), x2)))
}

struct WetParams {
    g: f64, inv_g: f64,
    ca_on: bool, ca_k: f64,
    sat_on: bool, sat_k: f64, sat_inv: f64,
    low_on: bool, high_on: bool, air_on: bool,
    ex_on: bool, ex_k: f64,
}

pub struct Climax {
    f2: f64, up: [Biquad; 2], dn: [Biquad; 2], low_s: Biquad, high_s: Biquad, air_s: Biquad, ex1: Biquad, ex2: Biquad, ex3: Biquad,
    tf_a: f64, tf: [f64; 2], env_a: f64, env_r: f64, env: [f64; 2], dc_a: f64, dc: [f64; 2], gc_a: f64, ms_in: f64, ms_out: f64, gc: f64,
    p: [f64; 13], t: [f64; 13], cur: [f64; 13], started: bool, moving: bool, glide_n: usize, glide_k: f64, byp: f64,
}
impl Climax {
    fn target_from(p: &[f64; 13]) -> [f64; 13] {
        let mut t = *p;
        t[DRIVE] = crate::fast_exp10(p[DRIVE] * 0.05);
        t[SAT] = p[SAT] * 0.01;
        t[OUT] = crate::fast_exp10(p[OUT] * 0.05);
        t[ON] = if p[ON] != 0. { 1. } else { 0. };
        t
    }
    pub fn new(fs: f64) -> Self {
        let f2 = fs * 2.;
        let mut up = [Biquad::new(); 2]; let mut dn = [Biquad::new(); 2];
        // 2x: a 4th-order Butterworth low-pass at 0.45 of the base rate, each way
        for (k, q) in [(0, 0.5412), (1, 1.3066)] { up[k].set(Bq::Lp, f2, 0.45 * fs, q, 0.); dn[k].set(Bq::Lp, f2, 0.45 * fs, q, 0.); }
        let t = Self::target_from(&CLIMAX_DEFAULT);
        Climax { f2, up, dn, low_s: Biquad::new(), high_s: Biquad::new(), air_s: Biquad::new(), ex1: Biquad::new(), ex2: Biquad::new(), ex3: Biquad::new(),
            tf_a: 1. - (-2. * PI * 150. / f2).exp(), tf: [0.; 2], env_a: 1. - (-1. / (0.004 * f2)).exp(), env_r: 1. - (-1. / (0.06 * f2)).exp(), env: [0.; 2],
            dc_a: 1. - (-2. * PI * 8. / fs).exp(), dc: [0.; 2], gc_a: 1. - (-1. / (0.3 * f2)).exp(), ms_in: 1e-9, ms_out: 1e-9, gc: 1.,
            p: CLIMAX_DEFAULT, t, cur: [0.; 13], started: false, moving: true, glide_n: 0, glide_k: 0., byp: 1. }
    }
    pub fn set(&mut self, p: &ClimaxParams) {
        let mut changed = false;
        for i in 0..13 {
            if p.0[i].is_finite() {
                let v = p.0[i].clamp(CLIMAX_DEFS[i].2, CLIMAX_DEFS[i].3);
                if v != self.p[i] { self.p[i] = v; changed = true; }
            }
        }
        if changed {
            self.t = Self::target_from(&self.p);
            self.moving = true;
        }
    }
    /// Gains glide a block at a time toward their targets; the filters follow the same glide.
    #[cold]
    #[inline(never)]
    fn glide_slow(&mut self, n: usize) {
        let t = self.t;
        let first = !self.started;
        if first { self.started = true; self.cur = t; self.byp = t[ON]; }
        if self.glide_n != n {
            self.glide_n = n;
            self.glide_k = 1. - crate::fast_exp2((0.75f64.log2()) * (n as f64 * (1.0 / 128.0)));
        }
        let k = self.glide_k;
        let mut moved = false;
        let mut still_moving = false;
        for i in 0..13 {
            let d = t[i] - self.cur[i];
            let ad = d.abs();
            if ad > 1e-6 {
                if ad < 1e-4 { self.cur[i] = t[i]; } else { self.cur[i] += d * k; still_moving = true; }
                moved = true;
            }
        }
        self.moving = still_moving;
        if moved || first {
            let (f2, c) = (self.f2, self.cur);
            // boost-only 0..10 as 0..+12 dB for the shelves, 0..+9 dB for Air
            self.low_s.set(Bq::Ls, f2, c[LOWF], SHELF, c[LOW] * 1.2); self.high_s.set(Bq::Hs, f2, c[HIGHF], SHELF, c[HIGH] * 1.2);
            self.air_s.set(Bq::Hs, f2, c[AIRF], SHELF, c[AIR] * 0.9);
            self.ex1.set(Bq::Hp, f2, c[AIRF] * 0.5, 0.707, 0.); self.ex2.set(Bq::Hp, f2, c[AIRF] * 0.5, 0.707, 0.); self.ex3.set(Bq::Hp, f2, c[AIRF] * 0.7, 0.707, 0.);
        }
    }
    /// One sample of the wet path at 2x, channel ch.
    #[cfg_attr(all(target_arch = "wasm32", target_feature = "simd128"), allow(dead_code))]
    #[inline(always)]
    fn wet(&mut self, x: f64, ch: usize, wp: &WetParams) -> f64 {
        let x0 = x;
        let mut y = x * wp.g;
        // the transformer: its low band saturates first and hardest
        self.tf[ch] = crate::fmadd(y - self.tf[ch], self.tf_a, self.tf[ch]);
        let lo = self.tf[ch];
        y += crate::fmadd(ctanh(lo * 1.4), INV_1_4, -lo);
        // Class A: a little second harmonic, more as it is driven
        if wp.ca_on { let y2 = y * y; y += wp.ca_k * y2 / crate::fmadd(0.25, y2, 1.); }
        // saturation: tanh(k y)/k is unity when quiet and rounds the peaks
        if wp.sat_on { y = ctanh(wp.sat_k * y) * wp.sat_inv; }
        y *= wp.inv_g;
        // matched in level to what came in, so drive and saturation change the colour and not the loudness
        self.ms_in = crate::fmadd(x0 * x0 - self.ms_in, self.gc_a, self.ms_in);
        self.ms_out = crate::fmadd(y * y - self.ms_out, self.gc_a, self.ms_out);
        y *= self.gc;
        if wp.low_on { y = self.low_s.run(y, ch); }
        if wp.high_on { y = self.high_s.run(y, ch); }
        // the exciter: the band above Air, at unit level against its own envelope, bent, then only what is new kept
        if wp.ex_on {
            let u = self.ex1.run(y, ch); let h = self.ex2.run(u, ch); let a = h.abs();
            let env = crate::fmadd(a - self.env[ch], if a > self.env[ch] { self.env_a } else { self.env_r }, self.env[ch]);
            self.env[ch] = env;
            let u = (h / (env + 1e-5)).clamp(-4., 4.);
            let bent = (crate::fmadd(ctanh(1.8 * u), INV_1_8, crate::fmadd(0.3 * u, u, -u))) * env;
            y = crate::fmadd(self.ex3.run(bent, ch), wp.ex_k, y);
        }
        if wp.air_on { self.air_s.run(y, ch) } else { y }
    }
    /// In place, on a stereo block.
    pub fn run(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if self.moving { self.glide_slow(n); }
        let on = self.cur[ON];
        if on < 0.001 && self.byp < 0.001 { return; }
        let (mix, out) = (self.cur[MIX], self.cur[OUT]);
        let c = self.cur;
        let sat_on = c[SAT] > 0.001;
        let sat_k = c[SAT] * 2.2;
        let wp = WetParams {
            g: c[DRIVE], inv_g: 1. / c[DRIVE],
            ca_on: c[CLASSA] > 0.001, ca_k: c[CLASSA] * 0.12,
            sat_on, sat_k, sat_inv: if sat_on { 1. / sat_k } else { 0. },
            low_on: c[LOW] > 0.01, high_on: c[HIGH] > 0.01, air_on: c[AIR] > 0.01,
            ex_on: c[EXCITE] > 0.001, ex_k: c[EXCITE] * 0.25,
        };
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        unsafe {
            self.run_simd128(l, r, n, on, mix, out, &wp);
            return;
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        for s in 0..n {
            self.byp = crate::fmadd(on - self.byp, 0.004, self.byp); let b = self.byp;
            if s & 15 == 0 {
                let m = if self.ms_in > 1e-8 { (self.ms_in / self.ms_out.max(1e-12)).sqrt() } else { 1. };
                self.gc = crate::fmadd(m.clamp(0.25, 4.) - self.gc, 0.05, self.gc);
            }
            for ch in 0..2 {
                let x = if ch == 1 { r[s] } else { l[s] } as f64;
                // k = 0
                let u0 = self.up[0].run(2. * x, ch); let v0 = self.up[1].run(u0, ch);
                let m0 = crate::fmadd(self.wet(v0, ch, &wp) - v0, mix, v0);
                let d0 = self.dn[0].run(m0, ch); let o = self.dn[1].run(d0, ch);
                // k = 1 (zero-stuffed)
                let u1 = self.up[0].run_zero(ch); let v1 = self.up[1].run(u1, ch);
                let m1 = crate::fmadd(self.wet(v1, ch, &wp) - v1, mix, v1);
                let d1 = self.dn[0].run(m1, ch); let _ = self.dn[1].run(d1, ch);
                // the DC the even harmonics leave, taken off
                self.dc[ch] = crate::fmadd(o - self.dc[ch], self.dc_a, self.dc[ch]);
                let oo = (o - self.dc[ch]) * out;
                let y = crate::fmadd(oo - x, b, x) as f32;
                if ch == 1 { r[s] = y } else { l[s] = y }
            }
        }
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline(always)]
    unsafe fn wet2(&mut self, x: core::arch::wasm32::v128, wp: &WetParams, gc_v: core::arch::wasm32::v128) -> core::arch::wasm32::v128 {
        use core::arch::wasm32::*;
        let x0 = x;
        let mut y = f64x2_mul(x, f64x2_splat(wp.g));
        // transformer low-band saturation (stereo f64x2)
        let tf_old = v128_load(self.tf.as_ptr() as *const v128);
        let lo = f64x2_add(tf_old, f64x2_mul(f64x2_sub(y, tf_old), f64x2_splat(self.tf_a)));
        v128_store(self.tf.as_mut_ptr() as *mut v128, lo);
        y = f64x2_add(y, f64x2_sub(f64x2_mul(ctanh2(f64x2_mul(lo, f64x2_splat(1.4))), f64x2_splat(INV_1_4)), lo));
        // Class A even harmonics
        if wp.ca_on {
            let y2 = f64x2_mul(y, y);
            y = f64x2_add(y, f64x2_div(f64x2_mul(f64x2_splat(wp.ca_k), y2), f64x2_add(f64x2_splat(1.0), f64x2_mul(f64x2_splat(0.25), y2))));
        }
        // tube-like saturation
        if wp.sat_on {
            y = f64x2_mul(ctanh2(f64x2_mul(f64x2_splat(wp.sat_k), y)), f64x2_splat(wp.sat_inv));
        }
        y = f64x2_mul(y, f64x2_splat(wp.inv_g));
        // level-match detectors (both lanes sequentially -> exact 300ms EMA)
        let x0_sq = f64x2_mul(x0, x0);
        let y_sq = f64x2_mul(y, y);
        let gc_a = self.gc_a;
        let ms_in = crate::fmadd(f64x2_extract_lane::<0>(x0_sq) - self.ms_in, gc_a, self.ms_in);
        self.ms_in = crate::fmadd(f64x2_extract_lane::<1>(x0_sq) - ms_in, gc_a, ms_in);
        let ms_out = crate::fmadd(f64x2_extract_lane::<0>(y_sq) - self.ms_out, gc_a, self.ms_out);
        self.ms_out = crate::fmadd(f64x2_extract_lane::<1>(y_sq) - ms_out, gc_a, ms_out);
        y = f64x2_mul(y, gc_v);
        if wp.low_on { y = self.low_s.run2(y); }
        if wp.high_on { y = self.high_s.run2(y); }
        // exciter
        if wp.ex_on {
            let u = self.ex1.run2(y);
            let h = self.ex2.run2(u);
            let a = f64x2_abs(h);
            let env_old = v128_load(self.env.as_ptr() as *const v128);
            let atk_mask = f64x2_gt(a, env_old);
            let k_env = v128_bitselect(f64x2_splat(self.env_a), f64x2_splat(self.env_r), atk_mask);
            let env = f64x2_add(env_old, f64x2_mul(f64x2_sub(a, env_old), k_env));
            v128_store(self.env.as_mut_ptr() as *mut v128, env);
            let u = f64x2_min(f64x2_max(f64x2_div(h, f64x2_add(env, f64x2_splat(1e-5))), f64x2_splat(-4.0)), f64x2_splat(4.0));
            let t_u = f64x2_mul(ctanh2(f64x2_mul(f64x2_splat(1.8), u)), f64x2_splat(INV_1_8));
            let bent = f64x2_mul(f64x2_add(t_u, f64x2_sub(f64x2_mul(f64x2_mul(f64x2_splat(0.3), u), u), u)), env);
            y = f64x2_add(y, f64x2_mul(self.ex3.run2(bent), f64x2_splat(wp.ex_k)));
        }
        if wp.air_on { self.air_s.run2(y) } else { y }
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline(never)]
    unsafe fn run_simd128(&mut self, l: &mut [f32], r: &mut [f32], n: usize, on: f64, mix: f64, out: f64, wp: &WetParams) {
        use core::arch::wasm32::*;
        let full_wet = (mix - 1.0).abs() < 1e-12;
        let mix_v = f64x2_splat(mix);
        let out_v = f64x2_splat(out);
        let two_v = f64x2_splat(2.0);
        let dc_a_v = f64x2_splat(self.dc_a);
        let mut dc_v = v128_load(self.dc.as_ptr() as *const v128);
        let mut gc_v = f64x2_splat(self.gc);
        for s in 0..n {
            self.byp = crate::fmadd(on - self.byp, 0.004, self.byp);
            let b_v = f64x2_splat(self.byp);
            if s & 15 == 0 {
                let m = if self.ms_in > 1e-8 { (self.ms_in / self.ms_out.max(1e-12)).sqrt() } else { 1. };
                self.gc = crate::fmadd(m.clamp(0.25, 4.) - self.gc, 0.05, self.gc);
                gc_v = f64x2_splat(self.gc);
            }
            let x = f64x2(*l.get_unchecked(s) as f64, *r.get_unchecked(s) as f64);
            // k = 0
            let u0 = self.up[0].run2(f64x2_mul(two_v, x));
            let v0 = self.up[1].run2(u0);
            let w0 = self.wet2(v0, wp, gc_v);
            let m0 = if full_wet { w0 } else { f64x2_add(v0, f64x2_mul(f64x2_sub(w0, v0), mix_v)) };
            let d0 = self.dn[0].run2(m0);
            let o = self.dn[1].run2(d0);
            // k = 1 (zero-stuffed)
            let u1 = self.up[0].run_zero2();
            let v1 = self.up[1].run2(u1);
            let w1 = self.wet2(v1, wp, gc_v);
            let m1 = if full_wet { w1 } else { f64x2_add(v1, f64x2_mul(f64x2_sub(w1, v1), mix_v)) };
            let d1 = self.dn[0].run2(m1);
            let _ = self.dn[1].run2(d1);
            // DC blocker + bypass blend
            dc_v = f64x2_add(dc_v, f64x2_mul(f64x2_sub(o, dc_v), dc_a_v));
            let oo = f64x2_mul(f64x2_sub(o, dc_v), out_v);
            let y = f64x2_add(x, f64x2_mul(f64x2_sub(oo, x), b_v));
            *l.get_unchecked_mut(s) = f64x2_extract_lane::<0>(y) as f32;
            *r.get_unchecked_mut(s) = f64x2_extract_lane::<1>(y) as f32;
        }
        v128_store(self.dc.as_mut_ptr() as *mut v128, dc_v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branchless_ctanh_matches_exact_bounds() {
        for &x in &[-100.0, -3.5, -3.0, -2.5, -1.0, -0.1, 0.0, 0.1, 1.0, 2.5, 3.0, 3.5, 100.0] {
            let expected = if x > 3. { 1. } else if x < -3. { -1. } else {
                let x2 = x * x; x * (27. + x2) / (27. + 9. * x2)
            };
            assert!((ctanh(x) - expected).abs() < 1e-15, "x={x}: got {} expected {expected}", ctanh(x));
        }
    }
}
