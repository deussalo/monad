//! Per-source analysers for the stage's glow: every sounding part's own mix (after its own filter, EQ and effects,
//! before the room, the fields and the master) is summed to mono on a tap on the audio thread and pushed through a
//! preallocated lock-free SPSC ring to `TapAnalyser`, which runs off the audio thread at display rate (UI thread on
//! desktop/Android, 8th-quantum post on Web).
//!
//! Two 512-point spectra are extracted per live tap so lows and highs both stay crisp: the full-rate ring analyses
//! F_SPLIT..F_HI (10.7 ms window at 48 kHz, fast on transients), while an 8x-decimated ring behind a 6th-order
//! Butterworth low-pass analyses F_LO..F_SPLIT (an effective 4096-frame window, ~11.7 Hz bins at 48 kHz).
//! When both ranges update, both real rings are packed into a single 512-pt complex FFT (`ring_hi + i * ring_lo`) and
//! unpacked via conjugate symmetry; intermediate hops run a single 512-pt real FFT on `ring_hi` alone.
use crate::BLOCK;
use realfft::{num_complex::Complex32, RealFftPlanner, RealToComplex};
use rustfft::FftPlanner;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

/// Taps at once: parts beyond this many sounding together are not analysed.
pub const TAPS: usize = 32;
/// Maximum simultaneous taps analysed with FFT per display frame (loudest win; others decay smoothly).
pub const MAX_ANALYSE: usize = 16;
/// Bands per spectrum, log-spaced from F_LO to F_HI.
pub const BANDS: usize = 48;
pub const F_LO: f64 = 20.;
pub const F_HI: f64 = 20000.;
/// Crossover between the decimated low-end FFT and the full-rate high-end FFT (Hz).
pub const F_SPLIT: f64 = 1000.;
/// No tap: a sound that is not analysed.
pub const NO_TAP: u32 = u32::MAX;
const N: usize = 512;
/// Decimation factor for the low-end ring (effective window N * DECIM = 4096 frames).
const DECIM: usize = 8;
/// Nominal high-band hop (frames; ~10.7 ms at 48 kHz).
pub const HOP: usize = 512;
/// Low-end FFT update interval (frames; 32 ms at 48 kHz -> 62.5% overlap on the 85.3 ms decimated Hann window).
pub const HOP_LO: usize = 1536;
const QUIET_FRAMES: usize = 48 * HOP;
/// Preallocated SPSC ring capacity in tap-block chunks (1024 chunks = 32 blocks @ 32 live taps = 85 ms, 340 ms @ 8 taps).
const RING_CAP: usize = 1024;

/// Hardware FMA on aarch64 / x86_64+fma; plain mul+add elsewhere (avoids `libm::fmaf@plt` calls on baseline x86_64 & wasm32).
#[inline(always)]
fn fma(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    {
        a.mul_add(b, c)
    }
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    {
        a * b + c
    }
}

/// One analysed slot as the UI sees it. `level` 0..1 (RMS, dB-scaled), `bands` 0..1 (dB-scaled, -66 dB .. 0).
#[derive(Clone, Copy, Debug)]
pub struct TapOut {
    pub id: u32,
    pub level: f32,
    pub bands: [f32; BANDS],
}
impl Default for TapOut {
    fn default() -> Self {
        TapOut { id: NO_TAP, level: 0., bands: [0.; BANDS] }
    }
}

/// One touched tap's mono samples for a single audio block, passed lock-free from audio thread to `TapAnalyser`.
#[derive(Clone, Copy)]
struct TapChunk {
    id: u32,
    n: u16,
    _pad: u16,
    frame: u64,
    samples: [f32; BLOCK],
}

/// Consumer end of the lock-free tap stream; move this to the UI thread and pass to `TapAnalyser::new`.
pub struct TapConsumer {
    rx: rtrb::Consumer<TapChunk>,
    audio_frame: Arc<AtomicU64>,
}

/// Audio-thread tap accumulator: zero FFT, zero biquad, zero `log10`, zero allocations.
/// Automatically skips accumulation when no consumer is attached or the ring is full (e.g. screen off / backgrounded).
pub struct Taps {
    touched_n: usize,
    ids: [u32; TAPS],
    blk: [[f32; BLOCK]; TAPS],
    frame: u64,
    audio_frame: Arc<AtomicU64>,
    tx: rtrb::Producer<TapChunk>,
    rx: Option<TapConsumer>,
    accept: bool,
}

impl Taps {
    pub fn new(_fs: f64) -> Self {
        let (tx, rx) = rtrb::RingBuffer::new(RING_CAP);
        let audio_frame = Arc::new(AtomicU64::new(0));
        let consumer = TapConsumer { rx, audio_frame: audio_frame.clone() };
        Taps {
            touched_n: 0,
            ids: [NO_TAP; TAPS],
            blk: [[0.; BLOCK]; TAPS],
            frame: 0,
            audio_frame,
            tx,
            rx: Some(consumer),
            accept: false,
        }
    }

    /// Take the consumer end once (enabling tap accumulation on the audio thread).
    pub fn take_consumer(&mut self) -> Option<TapConsumer> {
        let c = self.rx.take()?;
        self.accept = true;
        Some(c)
    }

    /// Add a stereo sound for a part (from frame `at` within the block).
    #[inline]
    pub fn add(&mut self, id: u32, at: usize, l: &[f32], r: &[f32]) {
        if !self.accept || id == NO_TAP {
            return;
        }
        let len = l.len().min(r.len()).min(BLOCK.saturating_sub(at));
        if len == 0 {
            return;
        }
        if let Some(i) = self.ids[..self.touched_n].iter().position(|&x| x == id) {
            let b = &mut self.blk[i][at..at + len];
            for k in 0..len {
                b[k] += 0.5 * (l[k] + r[k]);
            }
            return;
        }
        if self.touched_n >= TAPS {
            return;
        }
        let i = self.touched_n;
        self.touched_n += 1;
        self.ids[i] = id;
        let b = &mut self.blk[i];
        if at == 0 && len == BLOCK {
            for k in 0..BLOCK {
                b[k] = 0.5 * (l[k] + r[k]);
            }
        } else {
            b.fill(0.);
            for k in 0..len {
                b[at + k] = 0.5 * (l[k] + r[k]);
            }
        }
    }

    /// Add a mono sound, scaled.
    #[inline]
    pub fn add_mono(&mut self, id: u32, x: &[f64], g: f64) {
        if !self.accept || id == NO_TAP {
            return;
        }
        let len = x.len().min(BLOCK);
        if len == 0 {
            return;
        }
        let gf = g as f32;
        if let Some(i) = self.ids[..self.touched_n].iter().position(|&v| v == id) {
            let b = &mut self.blk[i];
            for k in 0..len {
                b[k] = fma(x[k] as f32, gf, b[k]);
            }
            return;
        }
        if self.touched_n >= TAPS {
            return;
        }
        let i = self.touched_n;
        self.touched_n += 1;
        self.ids[i] = id;
        let b = &mut self.blk[i];
        if len == BLOCK {
            for k in 0..BLOCK {
                b[k] = (x[k] as f32) * gf;
            }
        } else {
            b.fill(0.);
            for k in 0..len {
                b[k] = (x[k] as f32) * gf;
            }
        }
    }

    /// Commit this block's touched taps into the lock-free ring and advance the audio frame counter.
    #[inline]
    pub fn end_block(&mut self, n: usize) {
        let f_start = self.frame;
        self.frame += n as u64;
        if self.rx.is_some() {
            // Consumer not taken yet (headless engine): skip everything.
            self.touched_n = 0;
            return;
        }
        let count = self.touched_n;
        self.touched_n = 0;
        if count > 0 {
            if let Ok(mut chunk) = self.tx.write_chunk_uninit(count) {
                let (s0, s1) = chunk.as_mut_slices();
                let mut src = 0;
                for slot in s0.iter_mut() {
                    slot.write(TapChunk {
                        id: self.ids[src],
                        n: n as u16,
                        _pad: 0,
                        frame: f_start,
                        samples: self.blk[src],
                    });
                    src += 1;
                }
                for slot in s1.iter_mut() {
                    slot.write(TapChunk {
                        id: self.ids[src],
                        n: n as u16,
                        _pad: 0,
                        frame: f_start,
                        samples: self.blk[src],
                    });
                    src += 1;
                }
                unsafe { chunk.commit_all(); }
            }
        }
        self.audio_frame.store(self.frame, Ordering::Release);
        // Pause accumulation automatically when the consumer stops draining (screen off / backgrounded).
        self.accept = self.tx.slots() >= TAPS;
    }

    /// Whether the audio thread is currently accepting samples into the ring (false if disconnected or ring full).
    pub fn accepting(&self) -> bool {
        self.accept
    }
}

/// How one band reads its FFT: Parseval RMS over bins `[lo..hi)` when the band is at least a bin wide, or linear
/// interpolation at a fractional bin `kf` when narrower (the lowest bass bands, so they step smoothly).
#[derive(Clone, Copy)]
enum BandRead {
    Peak(usize, usize),
    Interp(f32),
    Empty,
}
#[derive(Clone, Copy)]
struct BandSpec {
    low: bool,
    read: BandRead,
}

struct Slot {
    id: u32,
    ring_hi: [f32; N],
    w_hi: usize,
    hi_zeroed: usize,
    ring_lo: [f32; N],
    w_lo: usize,
    lo_zeroed: usize,
    dec: usize,
    lp: [[f32; 2]; 3],
    lp_active: bool,
    last_frame: u64,
    energy: f64,
    energy_frames: usize,
    quiet_frames: usize,
    lo_since: usize,
    has_lo: bool,
    hi_stale: u32,
}

impl Slot {
    fn empty() -> Self {
        Slot {
            id: NO_TAP,
            ring_hi: [0.; N],
            w_hi: 0,
            hi_zeroed: N,
            ring_lo: [0.; N],
            w_lo: 0,
            lo_zeroed: N,
            dec: 0,
            lp: [[0.; 2]; 3],
            lp_active: false,
            last_frame: 0,
            energy: 0.,
            energy_frames: 0,
            quiet_frames: 0,
            lo_since: 0,
            has_lo: false,
            hi_stale: 0,
        }
    }

    fn reset(&mut self, id: u32, frame: u64) {
        self.id = id;
        self.ring_hi.fill(0.);
        self.w_hi = 0;
        self.hi_zeroed = N;
        self.ring_lo.fill(0.);
        self.w_lo = 0;
        self.lo_zeroed = N;
        self.dec = (frame as usize) & (DECIM - 1);
        self.lp = [[0.; 2]; 3];
        self.lp_active = false;
        self.last_frame = frame;
        self.energy = 0.;
        self.energy_frames = 0;
        self.quiet_frames = 0;
        self.lo_since = 0;
        self.has_lo = false;
        self.hi_stale = 0;
    }

    /// Feed `samples` into `ring_hi` and (through the 6th-order `f32` Butterworth LP) into `ring_lo`.
    fn feed_samples(&mut self, samples: &[f32], lp: &[[f32; 5]; 3]) {
        let len = samples.len();
        // Fast slice copy into ring_hi (1 or 2 contiguous copies around wrap)
        let first = len.min(N - self.w_hi);
        self.ring_hi[self.w_hi..self.w_hi + first].copy_from_slice(&samples[..first]);
        if first < len {
            self.ring_hi[..len - first].copy_from_slice(&samples[first..]);
        }
        self.w_hi = (self.w_hi + len) & (N - 1);

        let c0 = lp[0];
        let c1 = lp[1];
        let c2 = lp[2];
        let (b00, b01, b02, na01, na02) = (c0[0], c0[1], c0[2], -c0[3], -c0[4]);
        let (b10, b11, b12, na11, na12) = (c1[0], c1[1], c1[2], -c1[3], -c1[4]);
        let (b20, b21, b22, na21, na22) = (c2[0], c2[1], c2[2], -c2[3], -c2[4]);
        let (mut z00, mut z01) = (self.lp[0][0], self.lp[0][1]);
        let (mut z10, mut z11) = (self.lp[1][0], self.lp[1][1]);
        let (mut z20, mut z21) = (self.lp[2][0], self.lp[2][1]);
        let mut w_lo = self.w_lo;
        let mut dec = self.dec;
        // Separate vectorizable sum-of-squares pass (LLVM auto-vectorizes with f32x4 on wasm32/aarch64/x86_64).
        let mut e = 0f32;
        for &x in samples {
            e = fma(x, x, e);
        }

        if dec == 0 && (len & (DECIM - 1)) == 0 {
            // Fast branchless DECIM=8 chunk path (99.9% case for BLOCK=128): emits ring_lo at chunk[0], skips branch for 1..7.
            for ch in samples.chunks_exact(DECIM) {
                let x = ch[0];
                let y0 = fma(b00, x, z00);
                z00 = fma(b01, x, fma(na01, y0, z01));
                z01 = fma(b02, x, na02 * y0);
                let y1 = fma(b10, y0, z10);
                z10 = fma(b11, y0, fma(na11, y1, z11));
                z11 = fma(b12, y0, na12 * y1);
                let y2 = fma(b20, y1, z20);
                z20 = fma(b21, y1, fma(na21, y2, z21));
                z21 = fma(b22, y1, na22 * y2);
                self.ring_lo[w_lo] = y2;
                w_lo = (w_lo + 1) & (N - 1);

                for &x in &ch[1..] {
                    let y0 = fma(b00, x, z00);
                    z00 = fma(b01, x, fma(na01, y0, z01));
                    z01 = fma(b02, x, na02 * y0);
                    let y1 = fma(b10, y0, z10);
                    z10 = fma(b11, y0, fma(na11, y1, z11));
                    z11 = fma(b12, y0, na12 * y1);
                    let y2 = fma(b20, y1, z20);
                    z20 = fma(b21, y1, fma(na21, y2, z21));
                    z21 = fma(b22, y1, na22 * y2);
                }
            }
        } else {
            for &x in samples {
                let y0 = fma(b00, x, z00);
                z00 = fma(b01, x, fma(na01, y0, z01));
                z01 = fma(b02, x, na02 * y0);

                let y1 = fma(b10, y0, z10);
                z10 = fma(b11, y0, fma(na11, y1, z11));
                z11 = fma(b12, y0, na12 * y1);

                let y2 = fma(b20, y1, z20);
                z20 = fma(b21, y1, fma(na21, y2, z21));
                z21 = fma(b22, y1, na22 * y2);

                if dec == 0 {
                    self.ring_lo[w_lo] = y2;
                    w_lo = (w_lo + 1) & (N - 1);
                }
                dec = (dec + 1) & (DECIM - 1);
            }
        }

        // Flush tiny tails so silence never hits denormals.
        let flush = |z: &mut f32| {
            if z.abs() < 1e-18 {
                *z = 0.;
            }
        };
        flush(&mut z00);
        flush(&mut z01);
        flush(&mut z10);
        flush(&mut z11);
        flush(&mut z20);
        flush(&mut z21);
        self.lp = [[z00, z01], [z10, z11], [z20, z21]];
        self.lp_active = (z00.abs() + z01.abs() + z10.abs() + z11.abs() + z20.abs() + z21.abs()) > 1e-12;
        self.w_lo = w_lo;
        self.dec = dec;
        self.hi_zeroed = 0;
        self.lo_zeroed = 0;
        self.energy += e as f64;
        self.energy_frames += len;
    }

    /// Advance a slot by `gap` silent frames, skipping biquads completely once `lp_active` flushes to zero.
    fn feed_silence(&mut self, gap: usize, lp: &[[f32; 5]; 3]) {
        if gap == 0 {
            return;
        }
        // Large gap (e.g. after a UI pause or ring drop): reset rings in O(1).
        if gap >= N * DECIM {
            if self.hi_zeroed < N {
                self.ring_hi.fill(0.);
                self.hi_zeroed = N;
            }
            if self.lo_zeroed < N {
                self.ring_lo.fill(0.);
                self.lo_zeroed = N;
            }
            self.lp = [[0.; 2]; 3];
            self.lp_active = false;
            self.w_hi = (self.w_hi + gap) & (N - 1);
            self.dec = (self.dec + gap) & (DECIM - 1);
            self.energy_frames += gap;
            return;
        }
        // Already completely silent and flushed: O(1) advance!
        if !self.lp_active && self.hi_zeroed >= N && self.lo_zeroed >= N {
            self.dec = (self.dec + gap) & (DECIM - 1);
            self.energy_frames += gap;
            return;
        }

        // Zero-fill ring_hi up to N samples.
        if self.hi_zeroed < N {
            let todo = gap.min(N - self.hi_zeroed);
            for _ in 0..todo {
                self.ring_hi[self.w_hi] = 0.;
                self.w_hi = (self.w_hi + 1) & (N - 1);
            }
            self.hi_zeroed = (self.hi_zeroed + gap).min(N);
        }

        // Drain Butterworth tail only while lp_active; after that just write zero decimated samples until ring_lo is clear.
        let mut rem = gap;
        if self.lp_active {
            let c0 = lp[0];
            let c1 = lp[1];
            let c2 = lp[2];
            let (mut z00, mut z01) = (self.lp[0][0], self.lp[0][1]);
            let (mut z10, mut z11) = (self.lp[1][0], self.lp[1][1]);
            let (mut z20, mut z21) = (self.lp[2][0], self.lp[2][1]);
            let mut w_lo = self.w_lo;
            let mut dec = self.dec;
            while rem > 0 {
                rem -= 1;
                let y0 = z00;
                z00 = fma(-c0[3], y0, z01);
                z01 = -c0[4] * y0;
                let y1 = fma(c1[0], y0, z10);
                z10 = fma(c1[1], y0, fma(-c1[3], y1, z11));
                z11 = fma(c1[2], y0, -c1[4] * y1);
                let y2 = fma(c2[0], y1, z20);
                z20 = fma(c2[1], y1, fma(-c2[3], y2, z21));
                z21 = fma(c2[2], y1, -c2[4] * y2);
                if dec == 0 {
                    self.ring_lo[w_lo] = y2;
                    w_lo = (w_lo + 1) & (N - 1);
                    self.lo_zeroed = 0;
                }
                dec = (dec + 1) & (DECIM - 1);
                if dec == 0 && (z00.abs() + z01.abs() + z10.abs() + z11.abs() + z20.abs() + z21.abs()) < 1e-12 {
                    z00 = 0.;
                    z01 = 0.;
                    z10 = 0.;
                    z11 = 0.;
                    z20 = 0.;
                    z21 = 0.;
                    self.lp_active = false;
                    break;
                }
            }
            self.lp = [[z00, z01], [z10, z11], [z20, z21]];
            self.w_lo = w_lo;
            self.dec = dec;
        }
        if rem > 0 {
            // LP is inactive (output is identically 0): only zero decimated entries until ring_lo is clear.
            if self.lo_zeroed < N {
                let first_hit = (DECIM - self.dec) & (DECIM - 1);
                let hits = if rem > first_hit { 1 + (rem - 1 - first_hit) / DECIM } else { 0 };
                let todo = hits.min(N - self.lo_zeroed);
                for _ in 0..todo {
                    self.ring_lo[self.w_lo] = 0.;
                    self.w_lo = (self.w_lo + 1) & (N - 1);
                }
                self.lo_zeroed = (self.lo_zeroed + hits).min(N);
            }
            self.dec = (self.dec + rem) & (DECIM - 1);
        }
        self.energy_frames += gap;
    }
}

/// Off-audio-thread spectrum analyser: drains `TapConsumer` at display rate and updates `out`.
pub struct TapAnalyser {
    rx: TapConsumer,
    now_frame: u64,
    ingest_frame: u64,
    ingest_had_chunks: bool,
    pending: [usize; TAPS],
    pending_len: usize,
    pending_pos: usize,
    pending_changed: bool,
    slots: Vec<Slot>,
    win: [f32; N],
    /// 6th-order Butterworth low-pass anti-aliasing filter (3 biquads: [b0, b1, b2, a1, a2]) ahead of DECIM.
    lp: [[f32; 5]; 3],
    specs: [BandSpec; BANDS],
    fft_c512: Arc<dyn rustfft::Fft<f32>>,
    cbuf: [Complex32; N],
    cscratch: Vec<Complex32>,
    fft_r512: Arc<dyn RealToComplex<f32>>,
    rbuf: [f32; N],
    rout: Vec<Complex32>,
    rscratch: Vec<Complex32>,
    mag2_hi: [f32; N / 2],
    mag2_lo: [f32; N / 2],
    /// Cap simultaneous analysed taps per drain (loudest win; ties rotate by staleness).
    pub max_analyse: usize,
    pub out: [TapOut; TAPS],
}

impl TapAnalyser {
    pub fn new(fs: f64, rx: TapConsumer) -> Self {
        let slots = (0..TAPS).map(|_| Slot::empty()).collect();
        let mut win = [0f32; N];
        for (i, w) in win.iter_mut().enumerate() {
            *w = (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()) as f32;
        }
        // 6th-order Butterworth at 0.225 * (fs / DECIM) (~1350 Hz at 48 kHz): flat (< 0.3 dB) through 1 kHz,
        // and ~80 dB down at 6 kHz (fs / DECIM) even in f32 DF2T.
        let fc = (0.225 * fs / DECIM as f64).min(0.45 * fs);
        let qs = [0.5176380902050415, 0.7071067811865476, 1.9318516525781366];
        let mut lp = [[0f32; 5]; 3];
        for (s, q) in qs.iter().enumerate() {
            let w0 = std::f64::consts::TAU * fc / fs;
            let (sw, cw) = (w0.sin(), w0.cos());
            let alpha = sw / (2. * q);
            let a0 = 1. + alpha;
            let b0 = (1. - cw) * 0.5 / a0;
            let b1 = (1. - cw) / a0;
            lp[s] = [b0 as f32, b1 as f32, b0 as f32, (-2. * cw / a0) as f32, ((1. - alpha) / a0) as f32];
        }
        let mut specs = [BandSpec { low: false, read: BandRead::Empty }; BANDS];
        let bin_hi = fs / N as f64;
        let bin_lo = fs / (DECIM * N) as f64;
        for (b, sp) in specs.iter_mut().enumerate() {
            let f0 = F_LO * (F_HI / F_LO).powf(b as f64 / BANDS as f64);
            let f1 = F_LO * (F_HI / F_LO).powf((b + 1) as f64 / BANDS as f64);
            let fc = (f0 * f1).sqrt();
            if f0 >= 0.5 * fs {
                *sp = BandSpec { low: false, read: BandRead::Empty };
                continue;
            }
            let low = fc <= F_SPLIT;
            let bin = if low { bin_lo } else { bin_hi };
            let read = if f1 - f0 < bin {
                BandRead::Interp((fc / bin).clamp(1., (N / 2 - 2) as f64) as f32)
            } else {
                let lo = ((f0 / bin).floor() as usize).clamp(1, N / 2 - 1);
                let hi = ((f1 / bin).ceil() as usize).clamp(lo + 1, N / 2);
                BandRead::Peak(lo, hi)
            };
            *sp = BandSpec { low, read };
        }
        let mut cplan = FftPlanner::new();
        let fft_c512 = cplan.plan_fft_forward(N);
        let cscratch = vec![Complex32::new(0., 0.); fft_c512.get_inplace_scratch_len()];
        let mut rplan = RealFftPlanner::new();
        let fft_r512 = rplan.plan_fft_forward(N);
        let rout = fft_r512.make_output_vec();
        let rscratch = fft_r512.make_scratch_vec();

        TapAnalyser {
            rx,
            now_frame: 0,
            ingest_frame: 0,
            ingest_had_chunks: false,
            pending: [0; TAPS],
            pending_len: 0,
            pending_pos: 0,
            pending_changed: false,
            slots,
            win,
            lp,
            specs,
            fft_c512,
            cbuf: [Complex32::new(0., 0.); N],
            cscratch,
            fft_r512,
            rbuf: [0.; N],
            rout,
            rscratch,
            mag2_hi: [0.; N / 2],
            mag2_lo: [0.; N / 2],
            max_analyse: MAX_ANALYSE,
            out: [TapOut::default(); TAPS],
        }
    }

    pub fn out(&self) -> &[TapOut; TAPS] {
        &self.out
    }

    fn slot_for(slots: &mut [Slot], id: u32, frame: u64) -> Option<usize> {
        if id == NO_TAP {
            return None;
        }
        if let Some(i) = slots.iter().position(|s| s.id == id) {
            return Some(i);
        }
        let i = slots.iter().position(|s| s.id == NO_TAP)?;
        slots[i].reset(id, frame);
        Some(i)
    }

    /// Drain pending audio chunks from the SPSC ring into slot sample rings without running FFTs yet.
    /// Can be called incrementally across quanta on single-threaded Web AudioWorklet to avoid biquad spikes.
    pub fn ingest(&mut self) {
        let mut target_frame = self.rx.audio_frame.load(Ordering::Acquire);
        let avail = self.rx.rx.slots();
        let lp = self.lp;
        if avail > 0 {
            self.ingest_had_chunks = true;
            if let Ok(chunk) = self.rx.rx.read_chunk(avail) {
                let (s0, s1) = chunk.as_slices();
                for c in s0.iter().chain(s1.iter()) {
                    let end = c.frame + c.n as u64;
                    if end > target_frame {
                        target_frame = end;
                    }
                    let Some(i) = Self::slot_for(&mut self.slots, c.id, c.frame) else { continue };
                    let s = &mut self.slots[i];
                    if c.frame > s.last_frame {
                        let gap = (c.frame - s.last_frame) as usize;
                        s.feed_silence(gap, &lp);
                        s.last_frame = c.frame;
                    }
                    let n = (c.n as usize).min(BLOCK);
                    s.feed_samples(&c.samples[..n], &lp);
                    s.last_frame = c.frame + n as u64;
                }
                chunk.commit_all();
            }
        }
        if target_frame > self.ingest_frame {
            self.ingest_frame = target_frame;
        }
    }

    /// Snap the current frame's active taps and RMS levels, queueing their FFTs for `step_fft`.
    pub fn begin_frame(&mut self) -> bool {
        self.ingest();
        let target_frame = self.ingest_frame;
        let had_chunks = std::mem::take(&mut self.ingest_had_chunks);
        if target_frame <= self.now_frame {
            self.pending_len = 0;
            self.pending_pos = 0;
            self.pending_changed = false;
            return false;
        }
        let delta = (target_frame - self.now_frame) as usize;
        self.now_frame = target_frame;
        let lp = self.lp;

        // Advance any active slot whose last_frame trails target_frame by silent frames.
        let mut changed = had_chunks;
        let mut active = [0usize; TAPS];
        let mut active_n = 0usize;
        for i in 0..TAPS {
            if self.slots[i].id == NO_TAP {
                self.out[i] = TapOut::default();
                continue;
            }
            changed = true;
            if target_frame > self.slots[i].last_frame {
                let gap = (target_frame - self.slots[i].last_frame) as usize;
                self.slots[i].feed_silence(gap, &lp);
                self.slots[i].last_frame = target_frame;
            }
            let e = std::mem::take(&mut self.slots[i].energy);
            let ef = std::mem::take(&mut self.slots[i].energy_frames);
            if e < 1e-10 {
                self.slots[i].quiet_frames += delta;
                if self.slots[i].quiet_frames > QUIET_FRAMES {
                    self.slots[i].id = NO_TAP;
                    self.out[i] = TapOut::default();
                } else {
                    self.out[i] = TapOut { id: self.slots[i].id, level: 0., bands: [0.; BANDS] };
                }
                continue;
            }
            self.slots[i].quiet_frames = 0;
            self.slots[i].lo_since += delta;
            let rms = (e / ef.max(1) as f64).sqrt();
            self.out[i].id = self.slots[i].id;
            self.out[i].level = db01((rms * 2.) as f32);
            active[active_n] = i;
            active_n += 1;
        }

        // Cap simultaneous FFTs to `max_analyse` loudest taps (equal loudness rotates by staleness); others decay smoothly.
        let cap = self.max_analyse.min(TAPS);
        if active_n > cap {
            active[..active_n].sort_by(|&a, &b| {
                let la = (self.out[a].level * 16.0) as u32;
                let lb = (self.out[b].level * 16.0) as u32;
                lb.cmp(&la)
                    .then_with(|| self.slots[b].hi_stale.cmp(&self.slots[a].hi_stale))
                    .then_with(|| self.out[b].level.total_cmp(&self.out[a].level))
            });
            for &i in &active[cap..active_n] {
                self.slots[i].hi_stale = self.slots[i].hi_stale.saturating_add(1);
                for b in &mut self.out[i].bands {
                    *b *= 0.85;
                }
            }
        }
        let n = active_n.min(cap);
        self.pending[..n].copy_from_slice(&active[..n]);
        self.pending_len = n;
        self.pending_pos = 0;
        self.pending_changed = changed;
        changed
    }

    /// Run up to `max_slots` pending tap FFTs queued by `begin_frame()`.
    pub fn step_fft(&mut self, max_slots: usize) -> usize {
        let end = (self.pending_pos + max_slots).min(self.pending_len);
        let ran = end - self.pending_pos;
        while self.pending_pos < end {
            let i = self.pending[self.pending_pos];
            self.pending_pos += 1;
            self.slots[i].hi_stale = 0;
            let do_lo = !self.slots[i].has_lo || self.slots[i].lo_since >= HOP_LO;
            if do_lo {
                self.analyse_packed(i);
                if !self.slots[i].has_lo {
                    self.slots[i].has_lo = true;
                    // Stagger subsequent low-FFT updates across slots so they don't all land on the same frame.
                    self.slots[i].lo_since = (i * (HOP_LO / 4)) % HOP_LO;
                } else {
                    self.slots[i].lo_since = 0;
                }
            } else {
                self.analyse_hi_only(i);
            }
        }
        ran
    }

    /// Finish any remaining FFTs from `begin_frame()` and return whether spectra changed.
    pub fn finish_frame(&mut self) -> bool {
        if self.pending_pos < self.pending_len {
            let rem = self.pending_len - self.pending_pos;
            self.step_fft(rem);
        }
        self.pending_len = 0;
        self.pending_pos = 0;
        std::mem::take(&mut self.pending_changed)
    }

    /// Drain all pending audio chunks from the SPSC ring and update spectra.
    /// Returns `true` if new audio frames arrived since the previous call.
    pub fn drain(&mut self) -> bool {
        if !self.begin_frame() {
            return false;
        }
        self.finish_frame()
    }

    /// Pack `ring_hi` (real) and `ring_lo` (imag) into ONE 512-pt complex FFT and unpack both via conjugate symmetry:
    ///   X_hi[k] = 0.5 * (Z[k] + conj(Z[N - k]))
    ///   X_lo[k] = -0.5i * (Z[k] - conj(Z[N - k]))
    fn analyse_packed(&mut self, i: usize) {
        let w_hi = self.slots[i].w_hi;
        let w_lo = self.slots[i].w_lo;
        let r_hi = &self.slots[i].ring_hi;
        let r_lo = &self.slots[i].ring_lo;
        for k in 0..N {
            let win = self.win[k];
            self.cbuf[k] = Complex32::new(r_hi[(w_hi + k) & (N - 1)] * win, r_lo[(w_lo + k) & (N - 1)] * win);
        }
        self.fft_c512.process_with_scratch(&mut self.cbuf, &mut self.cscratch);
        self.mag2_hi[0] = self.cbuf[0].re * self.cbuf[0].re;
        self.mag2_lo[0] = self.cbuf[0].im * self.cbuf[0].im;
        for k in 1..N / 2 {
            let z = self.cbuf[k];
            let zn = self.cbuf[N - k];
            let hr = z.re + zn.re;
            let hi = z.im - zn.im;
            let lr = z.im + zn.im;
            let li = zn.re - z.re;
            self.mag2_hi[k] = 0.25 * fma(hr, hr, hi * hi);
            self.mag2_lo[k] = 0.25 * fma(lr, lr, li * li);
        }
        self.read_bands_from_mag2(i, true);
        self.read_bands_from_mag2(i, false);
    }

    /// Intermediate hop: run a single 512-pt real FFT (256-pt complex core) on `ring_hi` alone.
    fn analyse_hi_only(&mut self, i: usize) {
        let w_hi = self.slots[i].w_hi;
        let r_hi = &self.slots[i].ring_hi;
        let first = N - w_hi;
        for (dst, (&src, &w)) in self.rbuf[..first].iter_mut().zip(r_hi[w_hi..].iter().zip(&self.win[..first])) {
            *dst = src * w;
        }
        for (dst, (&src, &w)) in self.rbuf[first..].iter_mut().zip(r_hi[..w_hi].iter().zip(&self.win[first..])) {
            *dst = src * w;
        }
        let _ = self.fft_r512.process_with_scratch(&mut self.rbuf, &mut self.rout, &mut self.rscratch);
        for k in 0..N / 2 {
            let c = self.rout[k];
            self.mag2_hi[k] = fma(c.re, c.re, c.im * c.im);
        }
        self.read_bands_from_mag2(i, false);
    }

    fn read_bands_from_mag2(&mut self, i: usize, low: bool) {
        // Parseval RMS across each multi-bin band so broadband highs keep their true band energy;
        // 3.266 / N scales a Hann-windowed full-scale sine to 1.
        const NORM_RMS2: f32 = (3.266 / N as f32) * (3.266 / N as f32);
        const NORM_PK: f32 = 4.0 / N as f32;
        let mag2 = if low { &self.mag2_lo } else { &self.mag2_hi };
        for (b, sp) in self.specs.iter().enumerate() {
            if sp.low != low {
                continue;
            }
            self.out[i].bands[b] = match sp.read {
                BandRead::Empty => 0.,
                BandRead::Peak(lo, hi) => {
                    let mut sum = 0f32;
                    for k in lo..hi {
                        sum += mag2[k];
                    }
                    db01_sq(sum * NORM_RMS2)
                }
                BandRead::Interp(kf) => {
                    let k0 = kf as usize;
                    let fr = kf - k0 as f32;
                    let m0 = mag2[k0].sqrt();
                    let m1 = mag2[k0 + 1].sqrt();
                    db01((m0 * (1. - fr) + m1 * fr) * NORM_PK)
                }
            };
        }
    }
}

/// Fast IEEE-754 `f32` log2 approximation for `x > 0` (Chebyshev degree-4 on [1, 2): max error 0.0007 dB).
#[inline]
fn fast_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let exp = ((bits >> 23) as i32 - 127) as f32;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // Degree-4 minimax polynomial for log2(m) on [1, 2)
    let p = fma(-0.07844068, m, 0.62603218);
    let p = fma(p, m, -2.07833517);
    let p = fma(p, m, 4.02921139);
    let p = fma(p, m, -2.49835315);
    exp + p
}

/// -66 dB .. 0 dB to 0..1 from linear amplitude.
#[inline]
fn db01(a: f32) -> f32 {
    // 20 * log10(2) / 66 = 0.0912212108
    fma(fast_log2(a.max(1e-9)), 0.09122121, 1.0).clamp(0., 1.)
}

/// -66 dB .. 0 dB to 0..1 from squared linear amplitude (avoids `sqrt` on multi-bin bands).
#[inline]
fn db01_sq(a2: f32) -> f32 {
    // 10 * log10(2) / 66 = 0.0456106054
    fma(fast_log2(a2.max(1e-18)), 0.045610605, 1.0).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_sine(t: &mut Taps, an: &mut TapAnalyser, fs: f64, id: u32, f: f64, frames: usize) -> TapOut {
        let mut ph = 0f64;
        for b in 0..(frames / BLOCK) {
            let mut l = [0f32; BLOCK];
            for x in l.iter_mut() {
                *x = (0.5 * (std::f64::consts::TAU * ph).sin()) as f32;
                ph += f / fs;
            }
            t.add(id, 0, &l, &l);
            t.end_block(BLOCK);
            if b % 6 == 5 {
                an.drain();
            }
        }
        an.drain();
        *an.out().iter().find(|o| o.id == id).expect("tap")
    }

    fn band_of(f: f64) -> usize {
        (((f / F_LO).ln() / (F_HI / F_LO).ln() * BANDS as f64) as usize).min(BANDS - 1)
    }

    #[test]
    fn fast_log2_accuracy() {
        let mut max_db_err = 0.0_f64;
        for i in 1..=20000 {
            let x = 1e-6_f32 * (1.001_f32).powi(i);
            if !x.is_finite() || x <= 0. {
                continue;
            }
            let approx_db = 20.0 * std::f64::consts::LOG10_2 * fast_log2(x) as f64;
            let exact_db = 20.0 * (x as f64).log10();
            max_db_err = max_db_err.max((approx_db - exact_db).abs());
        }
        assert!(max_db_err < 0.01, "fast_log2 max dB error too large: {max_db_err}");
    }

    #[test]
    fn packed_fft_matches_separate_ffts() {
        let fs = 48000.;
        let mut t = Taps::new(fs);
        let mut an = TapAnalyser::new(fs, t.take_consumer().unwrap());
        // Feed a rich signal containing both low (85 Hz, 310 Hz) and high (2200 Hz, 8500 Hz) content
        let mut ph = 0usize;
        for _ in 0..(8192 / BLOCK) {
            let mut l = [0f32; BLOCK];
            for x in l.iter_mut() {
                let s = ph as f64 / fs;
                *x = (0.25 * (std::f64::consts::TAU * 85. * s).sin()
                    + 0.2 * (std::f64::consts::TAU * 310. * s).sin()
                    + 0.2 * (std::f64::consts::TAU * 2200. * s).sin()
                    + 0.15 * (std::f64::consts::TAU * 8500. * s).sin()) as f32;
                ph += 1;
            }
            t.add(42, 0, &l, &l);
            t.end_block(BLOCK);
        }
        an.drain();
        let packed_bands = an.out().iter().find(|o| o.id == 42).unwrap().bands;

        // Reference: two completely separate 512-pt complex FFTs on ring_hi and ring_lo
        let slot = an.slots.iter().find(|s| s.id == 42).unwrap();
        let mut cplan = FftPlanner::new();
        let fft = cplan.plan_fft_forward(N);
        let run_sep = |ring: &[f32; N], w: usize| -> [f32; N / 2] {
            let mut buf: Vec<Complex32> = (0..N).map(|k| Complex32::new(ring[(w + k) & (N - 1)] * an.win[k], 0.)).collect();
            fft.process(&mut buf);
            let mut m2 = [0f32; N / 2];
            for k in 0..N / 2 {
                m2[k] = buf[k].norm_sqr();
            }
            m2
        };
        let ref_hi = run_sep(&slot.ring_hi, slot.w_hi);
        let ref_lo = run_sep(&slot.ring_lo, slot.w_lo);
        let norm_rms = 3.266 / N as f64;
        let norm_pk = 4. / N as f64;
        let exact_db01 = |a: f64| ((20. * a.max(1e-9).log10() + 66.) / 66.).clamp(0., 1.) as f32;
        let mut max_diff = 0f32;
        for (b, sp) in an.specs.iter().enumerate() {
            let m2 = if sp.low { &ref_lo } else { &ref_hi };
            let ref_v = match sp.read {
                BandRead::Empty => 0.,
                BandRead::Peak(lo, hi) => {
                    let sum: f64 = (lo..hi).map(|k| m2[k] as f64).sum();
                    exact_db01(sum.sqrt() * norm_rms)
                }
                BandRead::Interp(kf) => {
                    let k0 = kf as usize;
                    let fr = kf as f64 - k0 as f64;
                    let a = ((m2[k0] as f64).sqrt() * (1. - fr) + (m2[k0 + 1] as f64).sqrt() * fr) * norm_pk;
                    exact_db01(a)
                }
            };
            max_diff = max_diff.max((packed_bands[b] - ref_v).abs());
        }
        assert!(max_diff < 5e-4, "packed FFT differed from separate 2-FFT by {max_diff}");
    }

    #[test]
    fn sines_light_their_bands_across_low_and_high() {
        let fs = 48000.;
        // run long enough for the 4096-frame decimated low ring to fill cleanly
        for f in [30., 55., 140., 440., 950., 1200., 4000., 12000.] {
            let mut t = Taps::new(fs);
            let mut an = TapAnalyser::new(fs, t.take_consumer().unwrap());
            let o = feed_sine(&mut t, &mut an, fs, 7, f, 8192);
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
        let mut an = TapAnalyser::new(fs, t.take_consumer().unwrap());
        let o = feed_sine(&mut t, &mut an, fs, 3, 6000., 8192);
        let max_low = o.bands[..27].iter().copied().fold(0f32, f32::max);
        assert!(max_low < 0.05, "6 kHz aliased into low bands: max_low={max_low}, bands={:?}", &o.bands[..27]);
        assert!(o.bands[band_of(6000.)] > 0.8);
    }

    #[test]
    fn silent_taps_flush_lp_and_ring_pauses_when_undrained() {
        let fs = 48000.;
        let mut t = Taps::new(fs);
        let mut an = TapAnalyser::new(fs, t.take_consumer().unwrap());
        let l = [0.5f32; BLOCK];
        t.add(1, 0, &l, &l);
        t.end_block(BLOCK);
        an.drain();
        assert!(an.slots[0].lp_active);
        // Feed 16 silent blocks (2048 frames): LP should flush and deactivate
        for _ in 0..16 {
            t.end_block(BLOCK);
        }
        an.drain();
        assert!(!an.slots[0].lp_active, "LP filter should deactivate during silence");

        // Stop draining and push 32 live taps until ring fills: Taps should auto-pause
        for _ in 0..40 {
            for id in 0..32u32 {
                t.add(id, 0, &l, &l);
            }
            t.end_block(BLOCK);
        }
        assert!(!t.accepting(), "Taps should auto-pause when ring is full");
        // Drain on UI side, then next audio block resumes automatically
        an.drain();
        t.end_block(BLOCK);
        assert!(t.accepting(), "Taps should auto-resume after consumer drains");
    }

    #[test]
    fn deck_tap_follows_dj_filter_and_eq_kills() {
        use crate::{Cmd, DeckProg, DeckSet, Engine, Sample};
        use std::sync::Arc;
        let fs = 48000.;
        // bright sample: 80 Hz bass + 6000 Hz highs
        let n = fs as usize;
        let l: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / fs;
                (0.4 * (std::f64::consts::TAU * 80. * t).sin() + 0.4 * (std::f64::consts::TAU * 6000. * t).sin()) as f32
            })
            .collect();
        let smp = Arc::new(Sample { r: l.clone(), l, sr: fs });
        let run = |filter: f32, eq: [f32; 3]| -> TapOut {
            let mut e = Engine::new(fs as f32);
            let mut an = TapAnalyser::new(fs, e.take_tap_consumer().unwrap());
            let set = DeckSet {
                start: 0.,
                len: 1.,
                hold: false,
                level: 0.8,
                pan: 0.,
                pitch: 0.,
                sample: smp.clone(),
                mips: None,
                filter,
                res: 0.,
                eq,
                keylock: false,
                onsets: None,
                md: Default::default(),
            };
            e.command(Cmd::Deck { part: 99, set: Some(set) });
            e.command(Cmd::DeckPos { part: 99, prog: Some(DeckProg { f0: 0., ph0: 0., rate: 1. }) });
            let (mut bl, mut br) = ([0f32; 256], [0f32; 256]);
            for k in 0..48 {
                e.process(&mut bl, &mut br);
                if k % 4 == 3 {
                    an.drain();
                }
            }
            an.drain();
            *an.out().iter().find(|o| o.id == 99).expect("deck tap")
        };
        let open = run(0., [1., 1., 1.]);
        let lp = run(-0.75, [1., 1., 1.]);
        let hi_kill = run(0., [1., 1., 0.]);
        let b_lo = band_of(80.);
        let b_hi = band_of(6000.);
        assert!(open.bands[b_lo] > 0.6 && open.bands[b_hi] > 0.6, "open: lo={} hi={}", open.bands[b_lo], open.bands[b_hi]);
        assert!(
            lp.bands[b_lo] > 0.5 && lp.bands[b_hi] < open.bands[b_hi] - 0.3,
            "lp: lo={} hi={} vs open hi={}",
            lp.bands[b_lo],
            lp.bands[b_hi],
            open.bands[b_hi]
        );
        assert!(
            hi_kill.bands[b_lo] > 0.5 && hi_kill.bands[b_hi] < open.bands[b_hi] - 0.4,
            "hi_kill: lo={} hi={} vs open hi={}",
            hi_kill.bands[b_lo],
            hi_kill.bands[b_hi],
            open.bands[b_hi]
        );
    }

    #[test]
    fn paced_ingest_and_step_fft_matches_drain_exact() {
        let fs = 48000.0;
        let mut t1 = Taps::new(fs);
        let mut an1 = TapAnalyser::new(fs, t1.take_consumer().unwrap());
        let mut t2 = Taps::new(fs);
        let mut an2 = TapAnalyser::new(fs, t2.take_consumer().unwrap());
        let mut ph = [0.0f64; 6];
        let freqs = [65.0, 140.0, 440.0, 1800.0, 4200.0, 9500.0];
        let mut buf = [0.0f32; BLOCK];
        for blk in 0..48usize {
            for (ti, &f) in freqs.iter().enumerate() {
                for s in &mut buf {
                    *s = (std::f64::consts::TAU * ph[ti]).sin() as f32 * 0.5;
                    ph[ti] += f / fs;
                }
                t1.add(ti as u32 + 1, 0, &buf, &buf);
                t2.add(ti as u32 + 1, 0, &buf, &buf);
            }
            t1.end_block(BLOCK);
            t2.end_block(BLOCK);
            if blk % 4 == 1 { an2.ingest(); }
            if blk % 16 == 15 {
                let c1 = an1.drain();
                let c2a = an2.begin_frame();
                assert_eq!(c1, c2a);
                while an2.step_fft(2) > 0 {}
                let c2b = an2.finish_frame();
                assert_eq!(c1, c2b);
                for i in 0..TAPS {
                    assert_eq!(an1.out()[i].id, an2.out()[i].id);
                    assert_eq!(an1.out()[i].level.to_bits(), an2.out()[i].level.to_bits());
                    for b in 0..BANDS {
                        assert_eq!(an1.out()[i].bands[b].to_bits(), an2.out()[i].bands[b].to_bits(),
                            "mismatch at slot {i} band {b}");
                    }
                }
            }
        }
    }
}
