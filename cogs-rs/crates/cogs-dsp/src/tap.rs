//! Per-source analysers for the stage's glow: every sounding part's own mix (before the room, the fields and the
//! master) is summed to mono on a tap, and every HOP frames each live tap is windowed, FFT'd and folded into BANDS
//! log-spaced bands (a plain spectrum analyser per part). The UI reads `Taps::out`: (part id, level, bands) per slot.
//! Real-time safe: every buffer is allocated up front; a tap is claimed on first sound and freed after QUIET_HOPS
//! silent hops.
use crate::BLOCK;

/// Taps at once: parts beyond this many sounding together are not analysed.
pub const TAPS: usize = 32;
/// Bands per spectrum, log-spaced from F_LO to F_HI.
pub const BANDS: usize = 24;
pub const F_LO: f64 = 50.;
pub const F_HI: f64 = 14000.;
/// No tap: a sound that is not analysed.
pub const NO_TAP: u32 = u32::MAX;
const N: usize = 512;
const LOG_N: u32 = 9;
/// Frames between analyses (8 render quanta: the web side's state rate).
pub const HOP: usize = 1024;
const QUIET_HOPS: u32 = 24;

/// One analysed slot as the UI sees it. `level` 0..1 (RMS, dB-scaled), `bands` 0..1 (dB-scaled, -66 dB .. 0).
#[derive(Clone, Copy, Debug)]
pub struct TapOut { pub id: u32, pub level: f32, pub bands: [f32; BANDS] }
impl Default for TapOut { fn default() -> Self { TapOut { id: NO_TAP, level: 0., bands: [0.; BANDS] } } }

struct Slot { id: u32, ring: [f32; N], w: usize, blk: [f32; BLOCK], touched: bool, quiet: u32, energy: f64 }

pub struct Taps {
    slots: Vec<Slot>,
    since: usize,
    win: [f32; N],
    tw: Vec<(f32, f32)>,
    re: [f32; N],
    im: [f32; N],
    /// bin edges per band
    edges: [(usize, usize); BANDS],
    pub out: [TapOut; TAPS],
    /// a new analysis was made since the reader last cleared this
    pub fresh: bool,
}

impl Taps {
    pub fn new(fs: f64) -> Self {
        let slots = (0..TAPS).map(|_| Slot { id: NO_TAP, ring: [0.; N], w: 0, blk: [0.; BLOCK], touched: false, quiet: 0, energy: 0. }).collect();
        let mut win = [0f32; N];
        for (i, w) in win.iter_mut().enumerate() { *w = (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()) as f32; }
        let tw = (0..N / 2).map(|k| { let a = -std::f64::consts::TAU * k as f64 / N as f64; (a.cos() as f32, a.sin() as f32) }).collect();
        let mut edges = [(0, 0); BANDS];
        let bin = fs / N as f64;
        for (b, e) in edges.iter_mut().enumerate() {
            let f0 = F_LO * (F_HI / F_LO).powf(b as f64 / BANDS as f64);
            let f1 = F_LO * (F_HI / F_LO).powf((b + 1) as f64 / BANDS as f64);
            let lo = ((f0 / bin).floor() as usize).clamp(1, N / 2 - 1);
            let hi = ((f1 / bin).ceil() as usize).clamp(lo + 1, N / 2);
            *e = (lo, hi);
        }
        Taps { slots, since: 0, win, tw, re: [0.; N], im: [0.; N], edges, out: [TapOut::default(); TAPS], fresh: false }
    }

    fn slot(&mut self, id: u32) -> Option<usize> {
        if id == NO_TAP { return None }
        if let Some(i) = self.slots.iter().position(|s| s.id == id) { return Some(i) }
        let i = self.slots.iter().position(|s| s.id == NO_TAP)?;
        let s = &mut self.slots[i];
        s.id = id; s.ring.fill(0.); s.w = 0; s.quiet = 0; s.touched = false;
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

    /// The block is done: its sounds go into the rings; every HOP frames the live taps are analysed.
    pub fn end_block(&mut self, n: usize) {
        for s in self.slots.iter_mut() {
            if s.id == NO_TAP { continue }
            let mut e = 0f64;
            for k in 0..n {
                let x = if s.touched { s.blk[k] } else { 0. };
                e += (x * x) as f64;
                s.ring[s.w] = x; s.w = (s.w + 1) & (N - 1);
            }
            s.energy += e;
            s.touched = false;
        }
        self.since += n;
        if self.since < HOP { return }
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
            let rms = (e / HOP as f64).sqrt();
            self.analyse(i);
            self.out[i].id = self.slots[i].id;
            self.out[i].level = db01(rms * 2.);
        }
    }

    fn analyse(&mut self, i: usize) {
        let s = &self.slots[i];
        // the ring's last N frames, oldest first, windowed, in bit-reversed order
        for k in 0..N {
            let j = (k as u32).reverse_bits() >> (32 - LOG_N);
            self.re[j as usize] = s.ring[(s.w + k) & (N - 1)] * self.win[k];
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
        // magnitude per band: the loudest bin in it (a band's peak), scaled so a full-scale sine reads 1
        let norm = 4. / N as f64;
        for (b, &(lo, hi)) in self.edges.iter().enumerate() {
            let mut m = 0f32;
            for k in lo..hi { m = m.max(self.re[k] * self.re[k] + self.im[k] * self.im[k]); }
            self.out[i].bands[b] = db01((m as f64).sqrt() * norm);
        }
    }
}

/// -66 dB .. 0 dB to 0..1.
#[inline]
fn db01(a: f64) -> f32 { ((20. * a.max(1e-9).log10() + 66.) / 66.).clamp(0., 1.) as f32 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sine_lights_its_band() {
        let fs = 48000.;
        let mut t = Taps::new(fs);
        let f = 1000.;
        let mut ph = 0f64;
        for _ in 0..(HOP / BLOCK) {
            let mut l = [0f32; BLOCK];
            for x in l.iter_mut() { *x = (0.5 * (std::f64::consts::TAU * ph).sin()) as f32; ph += f / fs; }
            t.add(7, 0, &l, &l);
            t.end_block(BLOCK);
        }
        let o = t.out.iter().find(|o| o.id == 7).expect("tap 7");
        let band = ((f / F_LO).ln() / (F_HI / F_LO).ln() * BANDS as f64) as usize;
        let (best, _) = o.bands.iter().enumerate().fold((0, 0f32), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
        assert_eq!(best, band, "{:?}", o.bands);
        assert!(o.bands[band] > 0.8 && o.bands[0] < 0.3, "{:?}", o.bands);
        assert!(o.level > 0.7);
    }
}
