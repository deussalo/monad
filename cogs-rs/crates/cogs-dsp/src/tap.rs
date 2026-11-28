//! Per-source analysers for the stage's glow: every sounding part's own mix (after its own filter, EQ and effects,
//! before the room, the fields and the master) is summed to mono on a tap, and every HOP frames each live tap is
//! windowed, FFT'd and folded into BANDS log-spaced bands from F_LO (20 Hz) to F_HI (20 kHz).
//!
//! Two 512-point FFTs run per live tap so lows and highs both stay crisp: the full-rate ring analyses F_SPLIT..F_HI
//! (10.7 ms window at 48 kHz, fast on transients), while an 8x-decimated ring behind a 6th-order Butterworth low-pass
//! analyses F_LO..F_SPLIT (an effective 4096-frame window, ~11.7 Hz bins at 48 kHz). Real-time safe: every buffer is
//! allocated up front; a tap is claimed on first sound and freed after QUIET_HOPS silent hops.
use crate::BLOCK;

/// Taps at once: parts beyond this many sounding together are not analysed.
pub const TAPS: usize = 32;
/// Bands per spectrum, log-spaced from F_LO to F_HI.
pub const BANDS: usize = 48;
pub const F_LO: f64 = 20.;
pub const F_HI: f64 = 20000.;
/// Crossover between the decimated low-end FFT and the full-rate high-end FFT (Hz).
pub const F_SPLIT: f64 = 1000.;
/// No tap: a sound that is not analysed.
pub const NO_TAP: u32 = u32::MAX;
const N: usize = 512;
const LOG_N: u32 = 9;
/// Decimation factor for the low-end ring (effective window N * DECIM = 4096 frames).
const DECIM: usize = 8;
/// Frames between analyses (~10.7 ms at 48 kHz: fresh every 60 fps frame).
pub const HOP: usize = 512;
const QUIET_HOPS: u32 = 48;

/// One analysed slot as the UI sees it. `level` 0..1 (RMS, dB-scaled), `bands` 0..1 (dB-scaled, -66 dB .. 0).
#[derive(Clone, Copy, Debug)]
pub struct TapOut { pub id: u32, pub level: f32, pub bands: [f32; BANDS] }
impl Default for TapOut { fn default() -> Self { TapOut { id: NO_TAP, level: 0., bands: [0.; BANDS] } } }

/// How one band reads its FFT: a peak over bins `[lo..hi)` when the band is at least a bin wide, or linear
/// interpolation at a fractional bin `kf` when narrower (the lowest bass bands, so they step smoothly).
#[derive(Clone, Copy)]
enum BandRead {
    Peak(usize, usize),
    Interp(f64),
    Empty,
}
#[derive(Clone, Copy)]
struct BandSpec { low: bool, read: BandRead }

struct Slot {
    id: u32,
    ring_hi: [f32; N],
    w_hi: usize,
    ring_lo: [f32; N],
    w_lo: usize,
    dec: usize,
    lp: [[f64; 2]; 3],
    blk: [f32; BLOCK],
    touched: bool,
    quiet: u32,
    energy: f64,
}

pub struct Taps {
    slots: Vec<Slot>,
    since: usize,
    win: [f32; N],
    tw: Vec<(f32, f32)>,
    re: [f32; N],
    im: [f32; N],
    /// 6th-order Butterworth low-pass anti-aliasing filter (3 biquads: [b0, b1, b2, a1, a2]) ahead of DECIM.
    lp: [[f64; 5]; 3],
    specs: [BandSpec; BANDS],
    pub out: [TapOut; TAPS],
    /// a new analysis was made since the reader last cleared this
    pub fresh: bool,
}

impl Taps {
    pub fn new(fs: f64) -> Self {
        let slots = (0..TAPS).map(|_| Slot {
            id: NO_TAP,
            ring_hi: [0.; N],
            w_hi: 0,
            ring_lo: [0.; N],
            w_lo: 0,
            dec: 0,
            lp: [[0.; 2]; 3],
            blk: [0.; BLOCK],
            touched: false,
            quiet: 0,
            energy: 0.,
        }).collect();
        let mut win = [0f32; N];
        for (i, w) in win.iter_mut().enumerate() { *w = (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()) as f32; }
        let tw = (0..N / 2).map(|k| { let a = -std::f64::consts::TAU * k as f64 / N as f64; (a.cos() as f32, a.sin() as f32) }).collect();
        // 6th-order Butterworth at 0.225 * (fs / DECIM) (~1350 Hz at 48 kHz): flat (< 0.3 dB) through 1 kHz,
        // and ~70 dB down by the first frequency that would alias back into 0..1 kHz.
        let fc = (0.225 * fs / DECIM as f64).min(0.45 * fs);
        let qs = [0.5176380902050415, 0.7071067811865476, 1.9318516525781366];
        let mut lp = [[0.; 5]; 3];
        for (s, q) in qs.iter().enumerate() {
            let w0 = std::f64::consts::TAU * fc / fs;
            let (sw, cw) = (w0.sin(), w0.cos());
            let alpha = sw / (2. * q);
            let a0 = 1. + alpha;
            let b0 = (1. - cw) * 0.5 / a0;
            let b1 = (1. - cw) / a0;
            lp[s] = [b0, b1, b0, -2. * cw / a0, (1. - alpha) / a0];
        }
        let mut specs = [BandSpec { low: false, read: BandRead::Empty }; BANDS];
        let bin_hi = fs / N as f64;
        let bin_lo = fs / (DECIM * N) as f64;
        for (b, sp) in specs.iter_mut().enumerate() {
            let f0 = F_LO * (F_HI / F_LO).powf(b as f64 / BANDS as f64);
            let f1 = F_LO * (F_HI / F_LO).powf((b + 1) as f64 / BANDS as f64);
            let fc = (f0 * f1).sqrt();
            if f0 >= 0.5 * fs { *sp = BandSpec { low: false, read: BandRead::Empty }; continue }
            let low = fc <= F_SPLIT;
            let bin = if low { bin_lo } else { bin_hi };
            let read = if f1 - f0 < bin {
                BandRead::Interp((fc / bin).clamp(1., (N / 2 - 2) as f64))
            } else {
                let lo = ((f0 / bin).floor() as usize).clamp(1, N / 2 - 1);
                let hi = ((f1 / bin).ceil() as usize).clamp(lo + 1, N / 2);
                BandRead::Peak(lo, hi)
            };
            *sp = BandSpec { low, read };
        }
        Taps { slots, since: 0, win, tw, re: [0.; N], im: [0.; N], lp, specs, out: [TapOut::default(); TAPS], fresh: false }
    }

    fn slot(&mut self, id: u32) -> Option<usize> {
        if id == NO_TAP { return None }
        if let Some(i) = self.slots.iter().position(|s| s.id == id) { return Some(i) }
        let i = self.slots.iter().position(|s| s.id == NO_TAP)?;
        let s = &mut self.slots[i];
        s.id = id; s.ring_hi.fill(0.); s.w_hi = 0; s.ring_lo.fill(0.); s.w_lo = 0;
        s.dec = 0; s.lp = [[0.; 2]; 3]; s.quiet = 0; s.touched = false; s.energy = 0.;
        Some(i)
    }
    #[inline]
    fn blk(&mut self, i: usize) -> &mut [f32; BLOCK] {
        let s = &mut self.slots[i];
        if !s.touched { s.touched = true; s.blk.fill(0.); }
        &mut s.blk
    }
    /// Add a stereo sound for a part (from frame `at` within the block).
    pub fn add(&mut self, id: u32, at: usize, l: &[f32], r: &[f32]) {
        let Some(i) = self.slot(id) else { return };
        let b = self.blk(i);
        for k in 0..l.len().min(r.len()).min(BLOCK - at) { b[at + k] += 0.5 * (l[k] + r[k]); }
    }
    /// Add a mono sound, scaled.
    pub fn add_mono(&mut self, id: u32, x: &[f64], g: f64) {
        let Some(i) = self.slot(id) else { return };
        let b = self.blk(i);
        for k in 0..x.len().min(BLOCK) { b[k] += (x[k] * g) as f32; }
    }

    /// The block is done: its sounds go into both rings; every HOP frames the live taps are analysed.
    pub fn end_block(&mut self, n: usize) {
        let lp = self.lp;
        for s in self.slots.iter_mut() {
            if s.id == NO_TAP { continue }
            let mut e = 0f64;
            for k in 0..n {
                let x = if s.touched { s.blk[k] } else { 0. };
                e += (x * x) as f64;
                s.ring_hi[s.w_hi] = x;
                s.w_hi = (s.w_hi + 1) & (N - 1);
                // anti-alias and decimate by DECIM into the low-end ring
                let mut y = x as f64;
                for st in 0..3 {
                    let c = &lp[st];
                    let z = &mut s.lp[st];
                    let out = c[0] * y + z[0];
                    z[0] = c[1] * y - c[3] * out + z[1];
                    z[1] = c[2] * y - c[4] * out;
                    y = out;
                }
                if s.dec == 0 {
                    s.ring_lo[s.w_lo] = y as f32;
                    s.w_lo = (s.w_lo + 1) & (N - 1);
                }
                s.dec = (s.dec + 1) & (DECIM - 1);
            }
            // flush tiny biquad tails so silence never hits denormals
            for z in &mut s.lp { if z[0].abs() < 1e-20 { z[0] = 0.; } if z[1].abs() < 1e-20 { z[1] = 0.; } }
            s.energy += e;
            s.touched = false;
        }
        self.since += n;
        if self.since < HOP { return }
        let frames = self.since;
        self.since = 0;
        self.fresh = true;
        for i in 0..TAPS {
            if self.slots[i].id == NO_TAP { self.out[i] = TapOut::default(); continue }
            let e = std::mem::take(&mut self.slots[i].energy);
            if e < 1e-10 {
                self.slots[i].quiet += 1;
                if self.slots[i].quiet > QUIET_HOPS { self.slots[i].id = NO_TAP; self.out[i] = TapOut::default(); continue }
                self.out[i] = TapOut { id: self.slots[i].id, level: 0., bands: [0.; BANDS] };
                continue;
            }
            self.slots[i].quiet = 0;
            let rms = (e / frames as f64).sqrt();
            self.analyse(i);
            self.out[i].id = self.slots[i].id;
            self.out[i].level = db01(rms * 2.);
        }
    }

    /// Run one N-point Hann-windowed FFT into `self.re` / `self.im`, oldest sample first.
    fn run_fft(&mut self, i: usize, low: bool) {
        let (ring, w) = if low { (&self.slots[i].ring_lo, self.slots[i].w_lo) } else { (&self.slots[i].ring_hi, self.slots[i].w_hi) };
        for k in 0..N {
            let j = (k as u32).reverse_bits() >> (32 - LOG_N);
            self.re[j as usize] = ring[(w + k) & (N - 1)] * self.win[k];
            self.im[j as usize] = 0.;
        }
        let mut len = 2;
        while len <= N {
            let half = len / 2; let step = N / len;
            for st in (0..N).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = self.tw[k * step];
                    let (a, b) = (st + k, st + k + half);
                    let (xr, xi) = (self.re[b] * wr - self.im[b] * wi, self.re[b] * wi + self.im[b] * wr);
                    self.re[b] = self.re[a] - xr; self.im[b] = self.im[a] - xi;
                    self.re[a] += xr; self.im[a] += xi;
                }
            }
            len <<= 1;
        }
    }

    fn read_bands(&mut self, i: usize, low: bool) {
        // Parseval RMS across each multi-bin band so broadband highs (hi-hats, snares) keep their true band energy
        // instead of dropping by sqrt(bins); 3.266 / N scales a Hann-windowed full-scale sine to 1.
        let norm_rms = 3.266 / N as f64;
        let norm_pk = 4. / N as f64;
        for (b, sp) in self.specs.iter().enumerate() {
            if sp.low != low { continue }
            let a = match sp.read {
                BandRead::Empty => 0.,
                BandRead::Peak(lo, hi) => {
                    let mut sum = 0f64;
                    for k in lo..hi { sum += (self.re[k] * self.re[k] + self.im[k] * self.im[k]) as f64; }
                    sum.sqrt() * norm_rms
                }
                BandRead::Interp(kf) => {
                    let k0 = kf as usize;
                    let fr = kf - k0 as f64;
                    let m0 = ((self.re[k0] * self.re[k0] + self.im[k0] * self.im[k0]) as f64).sqrt();
                    let m1 = ((self.re[k0 + 1] * self.re[k0 + 1] + self.im[k0 + 1] * self.im[k0 + 1]) as f64).sqrt();
                    (m0 * (1. - fr) + m1 * fr) * norm_pk
                }
            };
            self.out[i].bands[b] = db01(a);
        }
    }

    fn analyse(&mut self, i: usize) {
        self.run_fft(i, true);
        self.read_bands(i, true);
        self.run_fft(i, false);
        self.read_bands(i, false);
    }
}

/// -66 dB .. 0 dB to 0..1.
#[inline]
fn db01(a: f64) -> f32 { ((20. * a.max(1e-9).log10() + 66.) / 66.).clamp(0., 1.) as f32 }

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_sine(t: &mut Taps, fs: f64, id: u32, f: f64, frames: usize) -> TapOut {
        let mut ph = 0f64;
        for _ in 0..(frames / BLOCK) {
            let mut l = [0f32; BLOCK];
            for x in l.iter_mut() { *x = (0.5 * (std::f64::consts::TAU * ph).sin()) as f32; ph += f / fs; }
            t.add(id, 0, &l, &l);
            t.end_block(BLOCK);
        }
        *t.out.iter().find(|o| o.id == id).expect("tap")
    }

    fn band_of(f: f64) -> usize {
        (((f / F_LO).ln() / (F_HI / F_LO).ln() * BANDS as f64) as usize).min(BANDS - 1)
    }

    #[test]
    fn sines_light_their_bands_across_low_and_high() {
        let fs = 48000.;
        // run long enough for the 4096-frame decimated low ring to fill cleanly
        for f in [30., 55., 140., 440., 950., 1200., 4000., 12000.] {
            let mut t = Taps::new(fs);
            let o = feed_sine(&mut t, fs, 7, f, 8192);
            let want = band_of(f);
            let (best, pk) = o.bands.iter().enumerate().fold((0, 0f32), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
            assert!((best as isize - want as isize).abs() <= 1, "f={f} Hz: best={best} want={want} pk={pk} bands={:?}", o.bands);
            assert!(pk > 0.75, "f={f} Hz: peak too low ({pk})");
            assert!(o.level > 0.7, "f={f} Hz: level too low ({})", o.level);
        }
    }

    #[test]
    fn high_frequency_does_not_alias_into_low_bands() {
        let fs = 48000.;
        // 6000 Hz = fs / DECIM, the worst-case aliasing frequency for 8x decimation
        let mut t = Taps::new(fs);
        let o = feed_sine(&mut t, fs, 3, 6000., 8192);
        let max_low = o.bands[..27].iter().copied().fold(0f32, f32::max);
        assert!(max_low < 0.05, "6 kHz aliased into low bands: max_low={max_low}, bands={:?}", &o.bands[..27]);
        assert!(o.bands[band_of(6000.)] > 0.8);
    }

    #[test]
    fn deck_tap_follows_dj_filter_and_eq_kills() {
        use crate::{Cmd, DeckProg, DeckSet, Engine, Sample};
        use std::sync::Arc;
        let fs = 48000.;
        // bright sample: 80 Hz bass + 6000 Hz highs
        let n = fs as usize;
        let l: Vec<f32> = (0..n).map(|i| {
            let t = i as f64 / fs;
            (0.4 * (std::f64::consts::TAU * 80. * t).sin() + 0.4 * (std::f64::consts::TAU * 6000. * t).sin()) as f32
        }).collect();
        let smp = Arc::new(Sample { r: l.clone(), l, sr: fs });
        let run = |filter: f32, eq: [f32; 3]| -> TapOut {
            let mut e = Engine::new(fs as f32);
            let set = DeckSet { start: 0., len: 1., hold: false, level: 0.8, pan: 0., pitch: 0., sample: smp.clone(),
                mips: None, filter, res: 0., eq, keylock: false, onsets: None, md: Default::default() };
            e.command(Cmd::Deck { part: 99, set: Some(set) });
            e.command(Cmd::DeckPos { part: 99, prog: Some(DeckProg { f0: 0., ph0: 0., rate: 1. }) });
            let (mut bl, mut br) = ([0f32; 256], [0f32; 256]);
            for _ in 0..48 { e.process(&mut bl, &mut br); }
            *e.taps().iter().find(|o| o.id == 99).expect("deck tap")
        };
        let open = run(0., [1., 1., 1.]);
        let lp = run(-0.75, [1., 1., 1.]);
        let hi_kill = run(0., [1., 1., 0.]);
        let b_lo = band_of(80.);
        let b_hi = band_of(6000.);
        assert!(open.bands[b_lo] > 0.6 && open.bands[b_hi] > 0.6, "open: lo={} hi={}", open.bands[b_lo], open.bands[b_hi]);
        assert!(lp.bands[b_lo] > 0.5 && lp.bands[b_hi] < open.bands[b_hi] - 0.3, "lp: lo={} hi={} vs open hi={}", lp.bands[b_lo], lp.bands[b_hi], open.bands[b_hi]);
        assert!(hi_kill.bands[b_lo] > 0.5 && hi_kill.bands[b_hi] < open.bands[b_hi] - 0.4, "hi_kill: lo={} hi={} vs open hi={}", hi_kill.bands[b_lo], hi_kill.bands[b_hi], open.bands[b_hi]);
    }
}
