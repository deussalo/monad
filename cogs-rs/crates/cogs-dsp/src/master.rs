//! The master chain of initAudio(): the master gain, the line amp (climax.rs), the 'distant' low-pass the listener's
//! distance sweeps, and a DynamicsCompressor as the limiter (threshold -10 dB, knee 8, ratio 3.5, attack 15 ms,
//! release 300 ms). The compressor is Chrome's (Blink's DynamicsCompressor), ported, makeup gain and 6 ms lookahead
//! included, since that is what the HTML build is heard through.

use std::f64::consts::{FRAC_PI_2, PI};

const PRE_DELAY: f64 = 0.006;
const MAX_PRE: usize = 1024;
const RZ: [f64; 4] = [0.09, 0.16, 0.42, 0.98];
const SAT_RELEASE: f64 = 0.0025;
/// Linear amplitude for -2 dB (10^(-2/20)): above this, `(-lin2db(atten)).max(2.)` clamps to 2 dB.
const ATTEN_2DB: f64 = 0.794_328_234_724_281_5;

#[inline]
fn db2lin(db: f64) -> f64 { 10f64.powf(0.05 * db) }
#[inline]
fn lin2db(x: f64) -> f64 { 20. * x.log10() }

/// sin(pi/2 * u) for u in [0, 1], max error < 2e-10, zero libm calls.
#[inline]
fn fast_sin_half_pi(u: f64) -> f64 {
    let x = FRAC_PI_2 * u;
    let x2 = x * x;
    let p = (1.0 / 6_227_020_800.0_f64).mul_add(x2, -1.0 / 39_916_800.0);
    let p = p.mul_add(x2, 1.0 / 362_880.0);
    let p = p.mul_add(x2, -1.0 / 5_040.0);
    let p = p.mul_add(x2, 1.0 / 120.0);
    let p = p.mul_add(x2, -1.0 / 6.0);
    x * p.mul_add(x2, 1.0)
}

pub struct Compressor {
    fs: f64, threshold: f64, knee: f64, ratio: f64, attack: f64, release: f64,
    lin_threshold: f64, slope: f64, knee_threshold: f64, db_knee_threshold: f64, db_yknee_threshold: f64, k: f64,
    post: f64, attack_frames: f64, sat_release_frames: f64, sat_rate_idle: f64, rel_poly: [f64; 5],
    pre: [Vec<f64>; 2], pr: usize, pw: usize, detector: f64, gain: f64, max_attack_diff: f64,
    /// the gain reduction now, dB (≤ 0)
    pub reduction: f64, meter_k: f64, meter_decay_32: f64,
}
impl Compressor {
    pub fn new(fs: f64, threshold: f64, knee: f64, ratio: f64, attack: f64, release: f64) -> Self {
        let pre_frames = ((PRE_DELAY * fs) as usize).min(MAX_PRE - 1);
        let meter_k = 1. - (-1. / (0.325 * fs)).exp();
        let mut c = Compressor {
            fs, threshold, knee, ratio, attack, release,
            lin_threshold: 0., slope: 0., knee_threshold: 0., db_knee_threshold: 0., db_yknee_threshold: 0., k: 0.,
            post: 1., attack_frames: 1., sat_release_frames: 1., sat_rate_idle: 0., rel_poly: [0.; 5],
            pre: [vec![0.; MAX_PRE], vec![0.; MAX_PRE]], pr: 0, pw: pre_frames,
            detector: 0., gain: 1., max_attack_diff: -1., reduction: 0.,
            meter_k, meter_decay_32: (1. - meter_k).powi(32),
        };
        c.curve();
        c
    }
    /// Adjust the limiter's lookahead delay (seconds, 0..=MAX_PRE/fs); resets the delay line.
    pub fn set_pre_delay(&mut self, secs: f64) {
        let pre_frames = ((secs.max(0.) * self.fs) as usize).min(MAX_PRE - 1);
        self.pre[0].fill(0.);
        self.pre[1].fill(0.);
        self.pr = 0;
        self.pw = pre_frames;
    }
    #[inline]
    fn knee_curve(&self, x: f64, k: f64) -> f64 { if x < self.lin_threshold { x } else { self.lin_threshold + (1. - (-k * (x - self.lin_threshold)).exp()) / k } }
    #[inline]
    fn saturate(&self, x: f64, k: f64) -> f64 {
        if x < self.knee_threshold { return self.knee_curve(x, k); }
        db2lin(self.db_yknee_threshold + self.slope * (lin2db(x) - self.db_knee_threshold))
    }
    fn k_at_slope(&self, desired: f64) -> f64 {
        let db_x = self.threshold + self.knee; let x = db2lin(db_x);
        let (mut x2, mut db_x2) = (1., 0.);
        if x >= self.lin_threshold { x2 = x * 1.001; db_x2 = lin2db(x2); }
        let (mut min_k, mut max_k, mut k) = (0.1f64, 10000f64, 5f64);
        let mut slope = 1.;
        for _ in 0..15 {
            if x >= self.lin_threshold { let db_y = lin2db(self.knee_curve(x, k)); let db_y2 = lin2db(self.knee_curve(x2, k)); slope = (db_y2 - db_y) / (db_x2 - db_x); }
            if slope < desired { max_k = k; } else { min_k = k; }
            k = (min_k * max_k).sqrt();
        }
        k
    }
    fn curve(&mut self) {
        self.lin_threshold = db2lin(self.threshold); self.slope = 1. / self.ratio;
        let k = self.k_at_slope(1. / self.ratio);
        self.db_knee_threshold = self.threshold + self.knee; self.knee_threshold = db2lin(self.db_knee_threshold);
        self.db_yknee_threshold = lin2db(self.knee_curve(self.knee_threshold, k));
        self.k = k;
        self.post = (1. / self.saturate(1., k)).powf(0.6);
        self.attack_frames = self.attack.max(0.001) * self.fs;
        let release_frames = self.fs * self.release;
        self.sat_release_frames = SAT_RELEASE * self.fs;
        self.sat_rate_idle = db2lin(2. / self.sat_release_frames) - 1.;
        let base = |c: [f64; 4]| c[0] * RZ[0] + c[1] * RZ[1] + c[2] * RZ[2] + c[3] * RZ[3];
        self.rel_poly = [
            release_frames * base([0.9999999999999998, 1.8432219684323923e-16, -1.9373394351676423e-16, 8.824516011816245e-18]),
            release_frames * base([-1.5788320352845888, 2.3305837032074286, -0.9141194204840429, 0.1623677525612032]),
            release_frames * base([0.5334142869106424, -1.272736789213631, 0.9258856042207512, -0.18656310191776226]),
            release_frames * base([0.08783463138207234, -0.1694162967925622, 0.08588057951595272, -0.00429891410546283]),
            release_frames * base([-0.042416883008123074, 0.1115693827987602, -0.09764676325265872, 0.028494263462021576]),
        ];
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        let k = self.k;
        let post = self.post;
        let lin_th = self.lin_threshold;
        let attack_frames = self.attack_frames;
        let sat_release_frames = self.sat_release_frames;
        let sat_rate_idle = self.sat_rate_idle;
        let [a, b, c, d, e] = self.rel_poly;
        let mut fi = 0;
        let mut pr = self.pr;
        let mut pw = self.pw;
        while fi < n {
            let end = (fi + 32).min(n);
            // Fast path: detector & gain already at unity and entire 32-sample sub-block is below threshold.
            // Sound is bit-identical to the full loop with zero libm calls.
            if self.detector >= 1. - 1e-12 && self.gain >= 1. - 1e-12 {
                let mut pk = 0f32;
                for s in fi..end { pk = pk.max(l[s].abs()).max(r[s].abs()); }
                if (pk as f64) <= lin_th {
                    self.detector = 1.;
                    self.gain = 1.;
                    self.max_attack_diff = -1.;
                    let [p0, p1] = &mut self.pre;
                    for s in fi..end {
                        let (xl, xr) = (l[s] as f64, r[s] as f64);
                        p0[pw] = xl; p1[pw] = xr;
                        l[s] = (p0[pr] * post) as f32;
                        r[s] = (p1[pr] * post) as f32;
                        pr = (pr + 1) & (MAX_PRE - 1);
                        pw = (pw + 1) & (MAX_PRE - 1);
                    }
                    let m = end - fi;
                    if self.reduction < -1e-9 {
                        self.reduction *= if m == 32 { self.meter_decay_32 } else { (1. - self.meter_k).powi(m as i32) };
                    } else {
                        self.reduction = 0.;
                    }
                    fi = end;
                    continue;
                }
            }
            if !self.detector.is_finite() { self.detector = 1.; }
            let desired = self.detector;
            let scaled = if desired >= 1. - 1e-15 { 1. } else { desired.clamp(-1., 1.).asin() * (1. / FRAC_PI_2) };
            let releasing = scaled > self.gain;
            let mut diff = if scaled == 0. { if releasing { -1. } else { 1. } } else { lin2db(self.gain / scaled) };
            let rate;
            if releasing {
                self.max_attack_diff = -1.;
                if !diff.is_finite() { diff = -1.; }
                let x = 0.25 * (diff.clamp(-12., 0.) + 12.);
                let frames = (((e * x + d) * x + c) * x + b) * x + a;
                rate = db2lin(5. / frames);
            } else {
                if !diff.is_finite() { diff = 1.; }
                if self.max_attack_diff == -1. || self.max_attack_diff < diff { self.max_attack_diff = diff; }
                let eff = self.max_attack_diff.max(0.5);
                rate = 1. - (0.25 / eff).powf(1. / attack_frames);
            }
            let mut det = self.detector;
            let mut gain = self.gain;
            let mut min_warp = 1.0f64;
            let sub_n = end - fi;
            while fi < end {
                let (xl, xr) = (l[fi] as f64, r[fi] as f64);
                self.pre[0][pw] = xl; self.pre[1][pw] = xr;
                let abs_in = xl.abs().max(xr.abs());
                let atten = if abs_in <= lin_th {
                    1.
                } else {
                    self.saturate(abs_in, k) / abs_in
                };
                if atten > det {
                    let sat_rate = if atten >= ATTEN_2DB {
                        sat_rate_idle
                    } else {
                        db2lin((-lin2db(atten)) / sat_release_frames) - 1.
                    };
                    det += (atten - det) * sat_rate;
                } else {
                    det = atten;
                }
                det = det.min(1.);
                if !det.is_finite() { det = 1.; }
                if rate < 1. { gain += (scaled - gain) * rate; } else { gain = (gain * rate).min(1.); }
                let warp = if gain >= 1. - 1e-12 { 1. } else { fast_sin_half_pi(gain.clamp(0., 1.)) };
                if warp < min_warp { min_warp = warp; }
                let total = post * warp;
                l[fi] = (self.pre[0][pr] * total) as f32;
                r[fi] = (self.pre[1][pr] * total) as f32;
                fi += 1;
                pr = (pr + 1) & (MAX_PRE - 1);
                pw = (pw + 1) & (MAX_PRE - 1);
            }
            self.detector = if det.abs() < 1e-30 { 0. } else { det };
            self.gain = if gain.abs() < 1e-30 { 0. } else { gain };
            // Update gain-reduction meter once per 32-sample sub-block (0.67 ms at 48 kHz vs 325 ms decay)
            let db_real = if min_warp >= 1. - 1e-12 { 0. } else { lin2db(min_warp) };
            if db_real < self.reduction {
                self.reduction = db_real;
            } else {
                let decay = if sub_n == 32 { self.meter_decay_32 } else { (1. - self.meter_k).powi(sub_n as i32) };
                self.reduction = db_real + (self.reduction - db_real) * decay;
            }
        }
        self.pr = pr;
        self.pw = pw;
    }
}

/// A WebAudio lowpass (Chrome's: Q as resonance in dB), its frequency gliding as setTargetAtTime does.
pub struct Distant { fs: f64, pub target: f64, f: f64, q_db: f64, c: [f64; 5], z: [[f64; 4]; 2], glide: f64, set_f: f64, bypass: bool }
impl Distant {
    pub fn new(fs: f64) -> Self {
        let mut d = Distant { fs, target: 20000., f: 20000., q_db: 0.5, c: [0.; 5], z: [[0.; 4]; 2], glide: 1. - (-1. / (0.08 * fs)).exp(), set_f: -1., bypass: false };
        d.coefs();
        d
    }
    fn coefs(&mut self) {
        self.set_f = self.f;
        let nf = self.f / (self.fs * 0.5);
        if nf >= 1. { self.c = [1., 0., 0., 0., 0.]; self.bypass = true; return; }
        self.bypass = false;
        let w = PI * nf; let (cs, sn) = (w.cos(), w.sin()); let g = 10f64.powf(-0.05 * self.q_db); let al = 0.5 * sn * g;
        let a0 = 1. + al;
        self.c = [(1. - cs) / 2. / a0, (1. - cs) / a0, (1. - cs) / 2. / a0, -2. * cs / a0, (1. - al) / a0];
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.f == self.target {
            if self.set_f != self.f { self.coefs(); }
            if self.bypass { return; }
            let [c0, c1, c2, c3, c4] = self.c;
            let [mut lz0, mut lz1, mut lz2, mut lz3] = self.z[0];
            let [mut rz0, mut rz1, mut rz2, mut rz3] = self.z[1];
            for (sl, sr) in l.iter_mut().zip(r.iter_mut()) {
                let xl = *sl as f64;
                let yl = c0.mul_add(xl, c1.mul_add(lz0, c2.mul_add(lz1, (-c3).mul_add(lz2, -c4 * lz3))));
                lz1 = lz0; lz0 = xl; lz3 = lz2; lz2 = yl;
                *sl = yl as f32;

                let xr = *sr as f64;
                let yr = c0.mul_add(xr, c1.mul_add(rz0, c2.mul_add(rz1, (-c3).mul_add(rz2, -c4 * rz3))));
                rz1 = rz0; rz0 = xr; rz3 = rz2; rz2 = yr;
                *sr = yr as f32;
            }
            self.z[0] = [lz0, lz1, lz2, lz3];
            self.z[1] = [rz0, rz1, rz2, rz3];
            return;
        }
        for s in 0..l.len() {
            if self.f != self.target {
                self.f += (self.target - self.f) * self.glide;
                if (self.f - self.target).abs() < 1e-3 { self.f = self.target; }
                if s & 15 == 0 || self.f == self.target { self.coefs(); }
            }
            let [c0, c1, c2, c3, c4] = self.c;
            let z = &mut self.z[0]; let x = l[s] as f64;
            let y = c0.mul_add(x, c1.mul_add(z[0], c2.mul_add(z[1], (-c3).mul_add(z[2], -c4 * z[3]))));
            z[1] = z[0]; z[0] = x; z[3] = z[2]; z[2] = y; l[s] = y as f32;
            let z = &mut self.z[1]; let x = r[s] as f64;
            let y = c0.mul_add(x, c1.mul_add(z[0], c2.mul_add(z[1], (-c3).mul_add(z[2], -c4 * z[3]))));
            z[1] = z[0]; z[0] = x; z[3] = z[2]; z[2] = y; r[s] = y as f32;
        }
    }
}
