//! Transients in a sample, found once as it loads (off the audio thread): where each attack begins, to the sample, and
//! how strong it is. A deck's loop snaps its start to one; later, drum loops are chopped at them.
//!
//! The method is SuperFlux (Böck & Widmer 2013) at 100 frames a second, then a refinement in the waveform:
//! - a Hann STFT of the mono mix, N = 2048, hop sr/100;
//! - a log filterbank of 24 bands an octave from 30 Hz to 17 kHz, each band log10(1 + 1e4·E);
//! - the onset function is each band's rise over the previous frame's maximum of it and its two neighbours, summed
//!   and divided by bands/10. It stays absolute, not scaled to each file's loudest, so a pad doesn't sprout onsets;
//! - peaks are the maximum within ±30 ms and at least DELTA over the mean of [-100, +70] ms, 30 ms apart. The
//!   strength is the peak's height over that mean;
//! - each frame peak is moved to the attack's start: within [-40, +20] ms, the steepest rise of a 1.5 ms trailing
//!   energy of the pre-emphasised signal, walked back to 3 dB over the loudest of the 3 ms before it, then to a zero
//!   crossing up to 1 ms earlier. The frame peak alone lands about 8 ms early.

use crate::deck::Sample;
use realfft::RealFftPlanner;

/// An attack: where it starts (seconds), how strong it is (the onset function's rise over its local mean), and how
/// much its sound above 1.5 kHz rises there (nepers: ln of the energy's rise over two 5 ms steps), which tells a hit
/// or a consonant (several) from a note change or a chord's beating (under one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Onset { pub t: f64, pub strength: f32, pub hf: f32 }

/// How far before an onset a loop start snaps (seconds): the seam crossfades material from before the start, so a
/// little lead keeps the whole attack.
pub const LEAD: f64 = 0.0005;

const N_FFT: usize = 2048;
const FPS: f64 = 100.;
const BANDS_PER_OCT: f64 = 24.;
const FMIN: f64 = 30.;
const FMAX: f64 = 17000.;
const LOG_MUL: f32 = 1e4;
const DELTA: f32 = 0.15;
const PRE_MAX: f64 = 0.03;
const POST_MAX: f64 = 0.03;
const PRE_AVG: f64 = 0.10;
const POST_AVG: f64 = 0.07;
const MIN_GAP: f64 = 0.03;
/// The refinement only moves an onset to an attack whose level rises at least this much (dB within 1.5 ms).
const MIN_RISE_DB: f32 = 6.;

/// Triangular log-spaced filters over the FFT bins: (first bin, weights summing to 1). Duplicate centre bins merged.
fn filterbank(sr: f64) -> Vec<(usize, Vec<f32>)> {
    let bin_hz = sr / N_FFT as f64;
    let nb = N_FFT / 2 + 1;
    let mut bins = Vec::new();
    let mut f = FMIN;
    while f <= FMAX.min(sr / 2.) { bins.push(((f / bin_hz).round() as usize).min(nb - 1)); f *= 2f64.powf(1. / BANDS_PER_OCT) }
    bins.dedup();
    bins.windows(3).map(|w| {
        let (s, c, e) = (w[0], w[1], w[2]);
        let mut v: Vec<f32> = (s..=e).map(|k| if k <= c { if c == s { 1. } else { (k - s) as f32 / (c - s) as f32 } }
            else { (e - k) as f32 / (e - c) as f32 }).collect();
        if v.iter().all(|&a| a == 0.) { v[c - s] = 1. }
        let sum: f32 = v.iter().sum();
        for a in v.iter_mut() { *a /= sum }
        (s, v)
    }).collect()
}

/// The SuperFlux onset function, one value a frame (frame f centred on sample round(f·hop)), streaming: only the
/// previous frame's bands are kept.
fn superflux(x: &[f32], sr: f64) -> Vec<f32> {
    let hop = sr / FPS;
    let nfr = (x.len() as f64 / hop).ceil() as usize + 1;
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT);
    let win: Vec<f32> = (0..N_FFT).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N_FFT as f32).cos()).collect();
    let norm = 2. / win.iter().sum::<f32>();
    let fb = filterbank(sr);
    let nb = fb.len();
    if nb < 3 { return vec![0.; nfr] }
    let (mut buf, mut out, mut scr) = (fft.make_input_vec(), fft.make_output_vec(), fft.make_scratch_vec());
    let mut mag = vec![0f32; N_FFT / 2 + 1];
    let (mut prev, mut cur) = (vec![0f32; nb], vec![0f32; nb]);
    let mut o = vec![0f32; nfr];
    for f in 0..nfr {
        let c = (f as f64 * hop).round() as isize - (N_FFT / 2) as isize;
        for i in 0..N_FFT {
            let j = c + i as isize;
            buf[i] = if j >= 0 && (j as usize) < x.len() { x[j as usize] * win[i] } else { 0. };
        }
        if fft.process_with_scratch(&mut buf, &mut out, &mut scr).is_err() { continue }
        for (m, z) in mag.iter_mut().zip(out.iter()) { *m = z.norm() * norm }
        for (b, (s0, v)) in fb.iter().enumerate() {
            let e: f32 = v.iter().zip(&mag[*s0..]).map(|(a, m)| a * m).sum();
            cur[b] = (LOG_MUL * e + 1.).log10();
        }
        if f > 0 {
            let mut s = 0.;
            for b in 0..nb {
                let mx = prev[b.saturating_sub(1)..=(b + 1).min(nb - 1)].iter().cloned().fold(f32::MIN, f32::max);
                s += (cur[b] - mx).max(0.);
            }
            o[f] = s * 10. / nb as f32;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    o
}

/// madmom's offline peak picking: (frame, strength over the local mean).
fn pick(o: &[f32]) -> Vec<(usize, f32)> {
    let s = |t: f64| (t * FPS).round() as usize;
    let (pmx, qmx, pav, qav, gap) = (s(PRE_MAX), s(POST_MAX), s(PRE_AVG), s(POST_AVG), s(MIN_GAP));
    let n = o.len();
    let mut cs = vec![0f64; n + 1];
    for i in 0..n { cs[i + 1] = cs[i] + o[i] as f64 }
    let mut out: Vec<(usize, f32)> = Vec::new();
    for i in 0..n {
        let (a, b) = (i.saturating_sub(pav), (i + qav).min(n - 1));
        let mean = ((cs[b + 1] - cs[a]) / (b + 1 - a) as f64) as f32;
        if o[i] < mean + DELTA { continue }
        let (a, b) = (i.saturating_sub(pmx), (i + qmx).min(n - 1));
        if o[a..=b].iter().any(|&v| v > o[i]) { continue }
        if let Some(&(last, _)) = out.last() { if i - last <= gap { continue } }
        out.push((i, o[i] - mean));
    }
    out
}

/// A frame-level onset moved to the sample where its attack starts (never before lo).
fn refine(x: &[f32], sr: f64, t: f64, lo: usize) -> usize {
    let w = ((0.0015 * sr) as usize).max(8);
    let c = (t * sr) as isize;
    let s = (c - (0.040 * sr) as isize).max(lo as isize).max(w as isize + 1) as usize;
    let e = ((c + (0.020 * sr) as isize).max(0) as usize).min(x.len());
    if e <= s + 2 * w { return c.max(0) as usize }
    // pre-emphasis weights attacks over sustained lows; w samples of pre-roll so every window is full
    let y: Vec<f32> = (s - w..e).map(|i| x[i] - 0.97 * x[i - 1]).collect();
    let mut cs = vec![0f64; y.len() + 1];
    for i in 0..y.len() { cs[i + 1] = cs[i] + (y[i] as f64).powi(2) }
    // l[i]: the trailing window's energy (dB) ending at sample s + i
    let l: Vec<f32> = (0..e - s).map(|i| { let b = i + w + 1; (10. * ((cs[b] - cs[b - w]) / w as f64 + 1e-12).log10()) as f32 }).collect();
    let mut best = (f32::MIN, w);
    for i in w..l.len() { let r = l[i] - l[i - w]; if r > best.0 { best = (r, i) } }
    // no real rise in level (a legato pitch change, say): the waveform has nothing to say, keep the frame's time
    if best.0 < MIN_RISE_DB { return c.max(0) as usize }
    let jr = best.1;
    // the baseline is the loudest of the 3 ms before the rise, so a decaying tone's troughs don't pull the onset back
    let a0 = jr.saturating_sub(w);
    let b0 = a0.saturating_sub((0.003 * sr) as usize);
    let fl = if a0 > b0 { l[b0..a0].iter().cloned().fold(f32::MIN, f32::max) } else { l[..jr].iter().cloned().fold(f32::MAX, f32::min) };
    let mut k = jr;
    while k > 0 && l[k] > fl + 3. { k -= 1 }
    let mut on = s + k + 1;
    for d in 0..(0.001 * sr) as usize {
        let i = on - d;
        if i < 1 || i <= s { break }
        if (x[i] >= 0.) != (x[i - 1] >= 0.) || x[i] == 0. { on = i; break }
    }
    on
}

/// The rise above 1.5 kHz at sample i: the high band's energy in three 5 ms steps (the one before i and two after),
/// each step's rise in nepers summed.
fn hf_rise(x: &[f32], sr: f64, i: usize) -> f32 {
    let w = ((0.005 * sr) as usize).max(16);
    if i < 2 * w || i + 2 * w > x.len() { return 0. }
    let a = (-std::f64::consts::TAU * 1500. / sr).exp();
    // a one-pole low-pass run in from a little before, the high band what it leaves
    let mut lp = 0f64;
    let mut e = [0f64; 3];
    for j in i - 2 * w..i + 2 * w {
        let v = x[j] as f64;
        lp = v + (lp - v) * a;
        if j < i - w { continue }
        let b = (j + w - i) / w;
        let hp = v - lp;
        e[b.min(2)] += hp * hp;
    }
    let l = e.map(|v| (v / w as f64 + 1e-10).ln());
    ((l[1] - l[0]).max(0.) + (l[2] - l[1]).max(0.)) as f32
}

pub fn detect(s: &Sample) -> Vec<Onset> {
    let n = s.l.len().min(s.r.len());
    if n < N_FFT || s.sr <= 0. { return Vec::new() }
    let sr = s.sr;
    let x: Vec<f32> = (0..n).map(|i| 0.5 * (s.l[i] + s.r[i])).collect();
    let o = superflux(&x, sr);
    let mut out: Vec<Onset> = Vec::new();
    let mut lo = 0usize;
    for (f, st) in pick(&o) {
        let i = refine(&x, sr, f as f64 / FPS, lo);
        // the hard cut at a sample's end splatters like an attack; nothing starts that late anyway
        if i + (0.03 * sr) as usize >= n { continue }
        lo = i + (0.005 * sr) as usize;
        out.push(Onset { t: i as f64 / sr, strength: st, hf: hf_rise(&x, sr, i) });
    }
    out
}
