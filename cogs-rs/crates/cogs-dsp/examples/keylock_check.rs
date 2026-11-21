//! Keylock through the engine: a 440 Hz loop played slower or faster than recorded still sounds at 440 Hz (or at the
//! deck's pitch), at full level and without dropouts; a drum loop's attacks stay where the disc puts them; twelve
//! keylocked decks fit comfortably in real time.
//!   cargo run -p cogs-dsp --release --example keylock_check
use cogs_dsp::{onset, Cmd, DeckProg, DeckSet, Engine, Sample};
use std::sync::Arc;

const SR: f64 = 48000.;
fn tone() -> Arc<Sample> {
    let sr = 44100.;
    let n = (4. * sr) as usize;
    let l: Vec<f32> = (0..n).map(|i| (0.5 * (i as f64 / sr * 440. * std::f64::consts::TAU).sin()) as f32).collect();
    Arc::new(Sample { r: l.clone(), l, sr })
}
fn run(e: &mut Engine, secs: f64) -> Vec<f32> {
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0f32; 128], vec![0f32; 128]);
    for _ in 0..(secs * SR / 128.) as usize { e.process(&mut l, &mut r); out.extend_from_slice(&l); }
    out
}
fn peak_hz(x: &[f32]) -> f64 {
    let x = &x[..x.len().min(24000)];
    let pow = |f: f64| { let w = std::f64::consts::TAU * f / SR; let c = 2. * w.cos(); let (mut a, mut b) = (0., 0.);
        for &v in x { let y = v as f64 + c * a - b; b = a; a = y; } a * a + b * b - c * a * b };
    let mut best = (0., 0.);
    let mut f = 60.; while f < 2000. { let p = pow(f); if p > best.1 { best = (f, p) } f += 0.5; }
    best.0
}
fn rms(x: &[f32]) -> f64 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() }
/// the quietest 5 ms stretch, against the whole's rms: a dropout or a grain's dip shows here
fn dip(x: &[f32]) -> f64 { let w = 240; let all = rms(x); x.chunks(w).map(|c| rms(c) / all).fold(f64::MAX, f64::min) }
fn engine() -> Engine {
    let mut e = Engine::new(SR as f32);
    let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
    e
}

fn main() {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| { println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" }); ok &= pass };
    // the loop is 2 s, so 0.5 turns/s is as recorded
    for (semis, rate, want) in [(0.0f32, 0.35, 440.), (0.0, 0.7, 440.), (0.0, 0.5, 440.), (7.0, 0.35, 440. * 2f64.powf(7. / 12.)), (-5.0, 0.6, 440. * 2f64.powf(-5. / 12.))] {
        let mut e = engine();
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { pitch: semis, keylock: true, ..DeckSet::plain(tone(), 1.0, 2.0) }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate }) });
        let x = run(&mut e, 1.5);
        let s = &x[9600..];
        check(&format!("keylock, pitch {semis:+} at {:.1}x", rate / 0.5), (peak_hz(s) - want).abs() < want * 0.005 && (rms(s) - 0.25).abs() < 0.03 && dip(s) > 0.8,
            format!("{:.1} Hz (want {want:.1}), rms {:.3}, quietest 5 ms {:.2}", peak_hz(s), rms(s), dip(s)));
    }
    // backwards (a disc turning back, or flipped): still at its pitch, at full level
    for (semis, rate, want) in [(0.0f32, -0.35, 440.), (0.0, -0.7, 440.), (0.0, -0.5, 440.), (7.0, -0.4, 440. * 2f64.powf(7. / 12.))] {
        let mut e = engine();
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { pitch: semis, keylock: true, ..DeckSet::plain(tone(), 1.0, 2.0) }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate }) });
        let x = run(&mut e, 1.5);
        let s = &x[9600..];
        check(&format!("keylock backwards, pitch {semis:+} at {:.1}x", rate / 0.5), (peak_hz(s) - want).abs() < want * 0.005 && (rms(s) - 0.25).abs() < 0.03 && dip(s) > 0.8,
            format!("{:.1} Hz (want {want:.1}), rms {:.3}, quietest 5 ms {:.2}", peak_hz(s), rms(s), dip(s)));
    }
    // backwards it really runs backwards: a rising sweep falls, at the sample's own pitches
    {
        let sr = 44100.;
        let n = (4. * sr) as usize;
        // 300 Hz to 900 Hz over the loop (1 s .. 3 s), steady either side
        let mut ph = 0f64;
        let l: Vec<f32> = (0..n).map(|i| { let t = i as f64 / sr; let f = 300. + 600. * ((t - 1.) / 2.).clamp(0., 1.); ph += f * std::f64::consts::TAU / sr; (0.5 * ph.sin()) as f32 }).collect();
        let smp = Arc::new(Sample { r: l.clone(), l, sr });
        let mut e = engine();
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { keylock: true, ..DeckSet::plain(smp, 1.0, 2.0) }) });
        let f = e.frame() as f64;
        // from 0.9 of the loop backwards at 0.7x: the sweep's 840 Hz falling at 0.7 x 300 Hz a second
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0.9, rate: -0.35 }) });
        let x = run(&mut e, 1.6);
        let (a, b) = (peak_hz(&x[9600..19200]), peak_hz(&x[57600..67200]));
        // at 0.3 s and 1.3 s in: the disc at 0.9 - 0.35*0.3 and 0.9 - 0.35*1.3 turns
        let want = |s: f64| 300. + 600. * (0.9 - 0.35 * s);
        check("keylock backwards: a rising sweep falls", (a - want(0.3)).abs() < 25. && (b - want(1.3)).abs() < 25.,
            format!("{a:.0} Hz then {b:.0} Hz (want {:.0} then {:.0})", want(0.3), want(1.3)));
    }
    // off: the pitch follows the disc as before
    {
        let mut e = engine();
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet::plain(tone(), 1.0, 2.0)) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.35 }) });
        let x = run(&mut e, 1.0);
        check("keylock off at 0.7x", (peak_hz(&x[4800..]) - 308.).abs() < 2., format!("{:.1} Hz", peak_hz(&x[4800..])));
    }
    // a drum loop: clicks every 250 ms; at 0.7x each lands where the disc reaches it (357 ms apart), sharp
    {
        let sr = 44100.;
        let n = (4. * sr) as usize;
        let mut l = vec![0f32; n];
        let mut rng = 99u64;
        for k in 0..16 { let i0 = (0.25 * k as f64 * sr) as usize + 100;
            for j in 0..(0.08 * sr) as usize { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17;
                if i0 + j < n { l[i0 + j] += ((rng % 2000) as f32 / 1000. - 1.) * (-(j as f64 / sr) * 60.).exp() as f32 * 0.7 } } }
        let smp = Arc::new(Sample { r: l.clone(), l, sr });
        let ons = Arc::new(onset::detect(&smp));
        let strong = ons.iter().filter(|o| o.hf >= cogs_dsp::keylock::HF_LOCK).count();
        let mut e = engine();
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { keylock: true, onsets: Some(ons.clone()), ..DeckSet::plain(smp.clone(), 0.0, 4.0) }) });
        let f = e.frame() as f64;
        // 4 s loop: 0.25 turns/s is as recorded, 0.175 is 0.7x
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.175 }) });
        let x = run(&mut e, 3.0);
        // where the output's attacks are: each 1 ms block's energy jumping 10x over the last 10 ms's
        let env: Vec<f64> = x.chunks(48).map(|c| c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()).collect();
        let mut hits = Vec::new();
        for i in 10..env.len() { let before = env[i - 10..i].iter().cloned().fold(0., f64::max); if env[i] > 10. * before + 1e-6 && hits.last().map_or(true, |&h: &usize| i - h > 50) { hits.push(i) } }
        let want: Vec<f64> = (1..8).map(|k| (0.25 * k as f64 + 100. / sr) / 0.7).filter(|t| *t < 2.9).collect();
        let mut worst = 0f64; let mut found = 0;
        for w in &want { if let Some(d) = hits.iter().map(|h| (*h as f64 / 1000. - w).abs()).min_by(|a, b| a.partial_cmp(b).unwrap()) { if d < 0.02 { found += 1; worst = worst.max(d) } } }
        check("keylock drums at 0.7x: attacks where the disc puts them", found == want.len() && worst < 0.006,
            format!("{found}/{} found ({} sharp attacks seen, {strong} strong onsets), worst {:.1} ms", want.len(), hits.len(), worst * 1000.));
    }
    // twelve keylocked decks at 0.8x: real time with room to spare (and what twelve plain ones cost)
    for (kl, semis) in [(false, 0.0f32), (false, 3.0), (true, 0.0)] {
        let mut e = engine();
        let smp = tone();
        for d in 0..12u32 {
            e.command(Cmd::Deck { part: d, set: Some(DeckSet { keylock: kl, pitch: semis, level: 0.05, ..DeckSet::plain(smp.clone(), 0.5, 2.0) }) });
            let f = e.frame() as f64;
            e.command(Cmd::DeckPos { part: d, prog: Some(DeckProg { f0: f, ph0: d as f64 * 0.1, rate: 0.4 }) });
        }
        run(&mut e, 0.2);
        let t = std::time::Instant::now();
        run(&mut e, 5.0);
        let el = t.elapsed().as_secs_f64();
        if !kl { println!("     12 decks {}: {:.1} % of real time", if semis == 0. { "plain" } else { "re-pitched (WSOLA)" }, el / 5. * 100.); continue }
        check("12 keylocked decks", el < 5.0 * 0.5, format!("{:.1} % of real time ({:.1} ms/s per deck)", el / 5. * 100., el / 5. / 12. * 1000.));
    }
    println!("{}", if ok { "all ok" } else { "FAIL" });
    if !ok { std::process::exit(1) }
}
