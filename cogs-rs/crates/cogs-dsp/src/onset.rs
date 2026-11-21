//! Transients in a sample, found once as it loads (off the audio thread): where each attack begins, to the sample, and
//! how strong it is. A deck's loop snaps its start to one; later, drum loops are chopped at them.
//!
//! The method (a first version, to be refined): the mono mix split into four bands by one-pole crossovers; each band's
//! energy every HOP frames, log-compressed; the onset function is the sum of the bands' rises (a band-wise spectral
//! flux without an FFT). Peaks above a moving median plus a margin, at least MIN_GAP apart, are onsets; each is then
//! walked back to where the attack starts: the quietest short window just before it.

use crate::deck::Sample;

/// An attack: where it starts (seconds) and how strong it is (the onset function's height there, 0 .. ~1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Onset { pub t: f64, pub strength: f32 }

const HOP: usize = 256;
const MIN_GAP: f64 = 0.04;
const MEDIAN_HOPS: usize = 12;
const DELTA: f64 = 0.06;
/// The walk back to the attack's start: up to this far, in windows this long (seconds).
const BACK: f64 = 0.02;
const FINE: f64 = 0.0015;

pub fn detect(s: &Sample) -> Vec<Onset> {
    let n = s.l.len().min(s.r.len());
    if n < HOP * 4 || s.sr <= 0. { return Vec::new() }
    let sr = s.sr;
    // four bands: under 200 Hz, to 1.5 kHz, to 6 kHz, above
    let a = |fc: f64| 1. - (-std::f64::consts::TAU * fc / sr).exp();
    let (a1, a2, a3) = (a(200.), a(1500.), a(6000.));
    let (mut z1, mut z2, mut z3) = (0f64, 0f64, 0f64);
    let hops = n / HOP;
    let mut e = vec![[0f64; 4]; hops];
    for h in 0..hops {
        let mut acc = [0f64; 4];
        for i in h * HOP..(h + 1) * HOP {
            let x = 0.5 * (s.l[i] + s.r[i]) as f64;
            z1 += (x - z1) * a1; z2 += (x - z2) * a2; z3 += (x - z3) * a3;
            let b = [z1, z2 - z1, z3 - z2, x - z3];
            for k in 0..4 { acc[k] += b[k] * b[k] }
        }
        e[h] = acc.map(|v| (1. + 1000. * v / HOP as f64).ln());
    }
    // the onset function: each band's rise, summed, scaled to the loudest
    let mut odf = vec![0f64; hops];
    for h in 1..hops { odf[h] = (0..4).map(|k| (e[h][k] - e[h - 1][k]).max(0.)).sum() }
    let top = odf.iter().cloned().fold(0., f64::max);
    if top <= 0. { return Vec::new() }
    for v in &mut odf { *v /= top }
    // peaks: a local maximum, above the moving median by DELTA, MIN_GAP after the last
    let gap = (MIN_GAP * sr / HOP as f64).ceil() as usize;
    let mut out = Vec::new();
    let mut last: Option<usize> = None;
    let mut win = Vec::with_capacity(2 * MEDIAN_HOPS + 1);
    for h in 1..hops.saturating_sub(1) {
        if odf[h] < odf[h - 1] || odf[h] < odf[h + 1] || odf[h] <= 0. { continue }
        win.clear();
        win.extend_from_slice(&odf[h.saturating_sub(MEDIAN_HOPS)..(h + MEDIAN_HOPS + 1).min(hops)]);
        win.sort_by(f64::total_cmp);
        let med = win[win.len() / 2];
        if odf[h] < med + DELTA { continue }
        if last.map_or(false, |l| h - l < gap) {
            // the stronger of two too close wins
            if let Some(o) = out.last_mut() { let o: &mut (usize, f64) = o; if odf[h] > o.1 { *o = (h, odf[h]); last = Some(h) } }
            continue;
        }
        out.push((h, odf[h]));
        last = Some(h);
    }
    // to the sample: the rise is in hop h (its energy against hop h-1); walk back from the hop's end to the quietest
    // fine window, then forward to where the sound first rises clearly out of it
    let fine = ((FINE * sr) as usize).max(8);
    let back = (BACK * sr) as usize;
    let mut prev_t = 0usize;
    out.into_iter().map(|(h, st)| {
        let end = ((h + 1) * HOP).min(n);
        let from = end.saturating_sub(back + HOP).max(prev_t);
        let energy = |i: usize| -> f64 { (i..(i + fine).min(n)).map(|j| { let x = 0.5 * (s.l[j] + s.r[j]) as f64; x * x }).sum::<f64>() };
        let mut best = (end.saturating_sub(fine), f64::MAX);
        let mut i = end.saturating_sub(fine);
        while i >= from + fine { let v = energy(i); if v < best.1 { best = (i, v) } i -= fine / 2 }
        // the quiet floor's level, and the first sample past it that stands clearly above it
        let floor = (best.1 / fine as f64).sqrt();
        let peak = (best.0..end).map(|j| (0.5 * (s.l[j] + s.r[j])).abs() as f64).fold(0., f64::max);
        let thr = floor + (peak - floor) * 0.1;
        let at = (best.0..end).find(|&j| (0.5 * (s.l[j] + s.r[j])).abs() as f64 > thr).unwrap_or(best.0);
        prev_t = at;
        Onset { t: at as f64 / sr, strength: st as f32 }
    }).collect()
}
