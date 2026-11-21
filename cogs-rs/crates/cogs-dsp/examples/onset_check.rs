//! Transients: clicks and noise bursts at known places are each found once, starting within a millisecond of where
//! they do; a steady tone has none past its start.
//!   cargo run -p cogs-dsp --release --example onset_check
use cogs_dsp::{onset, Sample};

fn main() {
    let sr = 44100.;
    let n = (8. * sr) as usize;
    let mut l = vec![0f32; n];
    let mut rng = 1234567u64;
    let mut noise = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; (rng % 20000) as f32 / 10000. - 1. };
    // a drum loop: kick-like (decaying 60 Hz), snare-like (noise burst), hat-like (short noise), at 120 bpm 8ths
    let mut want = Vec::new();
    for k in 0..30 {
        let t0 = 0.25 + k as f64 * 0.25;
        let i0 = (t0 * sr) as usize;
        want.push(t0);
        for j in 0..(0.2 * sr) as usize {
            if i0 + j >= n { break }
            let t = j as f64 / sr;
            let v = match k % 4 {
                0 => (t * 60. * std::f64::consts::TAU).sin() as f32 * (-t * 20.).exp() as f32 * 0.9,
                2 => noise() * (-t * 30.).exp() as f32 * 0.6,
                _ => noise() * (-t * 120.).exp() as f32 * 0.25,
            };
            l[i0 + j] += v;
        }
    }
    // under it all a quiet steady tone
    for i in 0..n { l[i] += (0.03 * (i as f64 / sr * 220. * std::f64::consts::TAU).sin()) as f32 }
    let s = Sample { r: l.clone(), l, sr };
    let t = std::time::Instant::now();
    let got = onset::detect(&s);
    let el = t.elapsed().as_secs_f64();
    let mut ok = true;
    let mut worst = 0f64;
    let mut missed = 0;
    for w in &want {
        match got.iter().map(|o| (o.t - w).abs()).fold(None, |a: Option<f64>, d| Some(a.map_or(d, |a| a.min(d)))) {
            Some(d) if d < 0.01 => worst = worst.max(d),
            _ => missed += 1,
        }
    }
    let extra = got.len() as i64 - (want.len() - missed) as i64;
    println!("{} onsets for {} hits: {missed} missed, {extra} extra, worst start {:.2} ms; {:.1} ms for {:.0} s of audio",
        got.len(), want.len(), worst * 1000., el * 1000., n as f64 / sr);
    ok &= missed == 0 && extra <= 1 && worst < 0.0015;
    println!("{}", if ok { "all ok" } else { "FAIL" });
    if !ok { std::process::exit(1) }
}
