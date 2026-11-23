//! The turntable through the engine: a 440 Hz sample's loop at one turn per loop plays 440 Hz, half speed 220 Hz,
//! backwards still 440 Hz, a stopped vinyl deck is silent and a stopped hold deck keeps sounding; a scrub sent as a run
//! of new positions plays without clicks.
//!   cargo run -p cogs-dsp --release --example deck_check
use cogs_dsp::{Cmd, DeckProg, DeckSet, Engine, Sample};
use std::sync::Arc;

const SR: f64 = 48000.;
fn sample() -> Arc<Sample> {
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
fn hz(x: &[f32]) -> f64 { x.windows(2).filter(|p| (p[0] >= 0.) != (p[1] >= 0.)).count() as f64 / 2. / (x.len() as f64 / SR) }
/// the strongest frequency (a Goertzel scan, to 0.5 Hz): what is heard, where grains' beating fools a crossing count
fn peak_hz(x: &[f32]) -> f64 {
    let x = &x[..x.len().min(24000)];
    let pow = |f: f64| { let w = std::f64::consts::TAU * f / SR; let c = 2. * w.cos(); let (mut a, mut b) = (0., 0.);
        for &v in x { let y = v as f64 + c * a - b; b = a; a = y; } a * a + b * b - c * a * b };
    let mut best = (0., 0.);
    let mut f = 60.; while f < 2000. { let p = pow(f); if p > best.1 { best = (f, p) } f += 0.5; }
    best.0
}
fn rms(x: &[f32]) -> f64 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() }
/// the largest jump between samples, against what a 440 Hz sine at this level steps by
fn worst_step(x: &[f32]) -> f64 { x.windows(2).map(|p| (p[1] - p[0]).abs() as f64).fold(0., f64::max) }

fn main() {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| { println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" }); ok &= pass };
    for hold in [false, true] {
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: sample(), start: 1.0, len: 2.0, hold, level: 1.0, pan: 0.0, pitch: 0.0, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.5 }) });
        let x = run(&mut e, 1.0);
        if !hold { check("one turn per loop: as recorded", (hz(&x[4800..]) - 440.).abs() < 5., format!("{:.1} Hz, rms {:.3}", hz(&x[4800..]), rms(&x[4800..]))) }
        if !hold {
            let f = e.frame() as f64;
            e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0.5, rate: 0.25 }) });
            let x = run(&mut e, 1.0);
            check("half speed: an octave down", (hz(&x[4800..]) - 220.).abs() < 5., format!("{:.1} Hz", hz(&x[4800..])));
            let f = e.frame() as f64;
            e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0.75, rate: -0.5 }) });
            let x = run(&mut e, 1.0);
            check("backwards: same pitch", (hz(&x[4800..]) - 440.).abs() < 5., format!("{:.1} Hz", hz(&x[4800..])));
            // a scrub: a new position every 10 ms along a wobble, as a finger sends them
            let mut steps = 0f64;
            let mut worst = 0f64;
            for k in 0..100 {
                let t = k as f64 * 0.01;
                let ph = 0.3 + 0.05 * (t * 6.).sin();
                let rate = 0.05 * 6. * (t * 6.).cos();
                let f = e.frame() as f64;
                e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: ph, rate }) });
                let x = run(&mut e, 0.01);
                worst = worst.max(worst_step(&x)); steps += 1.;
            }
            let _ = steps;
            check("scrub: no clicks", worst < 0.2, format!("largest step {worst:.3}"));
        }
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0.2, rate: 0.0 }) });
        let x = run(&mut e, 1.0);
        let tail = &x[24000..];
        if hold { check("stopped hold deck: keeps sounding", rms(tail) > 0.1 && (hz(tail) - 440.).abs() < 20., format!("rms {:.3}, {:.1} Hz", rms(tail), hz(tail))) }
        else { check("stopped vinyl deck: silent", rms(tail) < 1e-3, format!("rms {:.2e}", rms(tail))) }
    }
    // re-pitched: the same disc speed, the pitch moved by the semitones asked, at full speed and at half
    for (semis, rate, want) in [(12.0f32, 0.5, 880.), (7.0, 0.5, 440. * 2f64.powf(7. / 12.)), (-12.0, 0.5, 220.), (-5.0, 0.25, 220. * 2f64.powf(-5. / 12.))] {
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: sample(), start: 1.0, len: 2.0, hold: false, level: 1.0, pan: 0.0, pitch: semis, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate }) });
        let x = run(&mut e, 1.0);
        let s = &x[4800..];
        check(&format!("pitch {semis:+} st at {rate} turns/s"), (peak_hz(s) - want).abs() < want * 0.01 && rms(s) > 0.2, format!("{:.1} Hz (want {want:.1}), rms {:.3}", peak_hz(s), rms(s)));
    }
    // played fast, a high tone is shifted out of hearing, not folded back into it; slowed, no grit above it
    let hi = {
        let sr = 44100.; let n = (4. * sr) as usize;
        let l: Vec<f32> = (0..n).map(|i| (0.5 * (i as f64 / sr * 15000. * std::f64::consts::TAU).sin()) as f32).collect();
        Arc::new(Sample { r: l.clone(), l, sr })
    };
    let mut fast = [0.; 2];
    for (k, mip) in [false, true].into_iter().enumerate() {
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        let mips = if mip { Some(Arc::new(cogs_dsp::Mips::build(&hi, 0.9, 3.1))) } else { None };
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: hi.clone(), start: 1.0, len: 2.0, hold: false, level: 1.0, pan: 0.0, pitch: 0.0, mips, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 1.5 }) });
        let x = run(&mut e, 0.5);
        fast[k] = rms(&x[4800..]);
    }
    check("3x fast: a 15 kHz tone does not fold back", fast[1] < 0.01, format!("rms {:.4} (without the levels {:.4})", fast[1], fast[0]));
    {
        // the 15 kHz tone at a fifth of its speed: 3 kHz, and the interpolator's images about 8.82 kHz (a fifth of the
        // sample's rate) either side of it, which the slowed sample does not hold
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: hi.clone(), start: 1.0, len: 2.0, hold: false, level: 1.0, pan: 0.0, pitch: 0.0, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.1 }) });
        let x = run(&mut e, 1.0);
        let s = &x[9600..33600];
        let pow = |f: f64| { let w = std::f64::consts::TAU * f / SR; let c = 2. * w.cos(); let (mut a, mut b) = (0., 0.);
            for &v in s { let y = v as f64 + c * a - b; b = a; a = y; } (a * a + b * b - c * a * b).sqrt() };
        let img = (pow(5820.).max(pow(11820.)) / pow(3000.)).log10() * 20.;
        check("0.2x slow: the interpolator's images held down", img < -25., format!("{img:.1} dB under the tone"));
    }
    // a deck in a field: its sound reaches the field's effect (here a delay, the deck sending only there)
    let mut ret = [0.; 2];
    for (k, sent) in [false, true].into_iter().enumerate() {
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        e.command(Cmd::Field { slot: 0, params: Some(cogs_dsp::fields::FieldParams::from_json(&serde_json::json!({"mode": "delay", "level": 1.0, "time": 0.1, "fb": 0.3}))) });
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: sample(), start: 1.0, len: 2.0, hold: false, level: 1.0, pan: 0.0, pitch: 0.0, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        let mut sd = cogs_dsp::Sends { dry: 0., ..Default::default() };
        if sent { sd.amt[0] = 1. }
        e.command(Cmd::DeckSends { part: 7, sends: sd });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.5 }) });
        let x = run(&mut e, 0.5);
        ret[k] = rms(&x[12000..]);
    }
    check("a deck in a field: heard through the field's effect", ret[1] > 0.02 && ret[0] < 1e-4, format!("rms {:.4} sent, {:.2e} not", ret[1], ret[0]));
    // the DJ filter and the isolator on the 440 Hz loop: off and flat, as it was; low-passed to 80 Hz, high-passed to
    // 10 kHz, or its mid band killed, it is all but gone; a low kill leaves it
    let level = |filter: f32, res: f32, eq: [f32; 3]| {
        let mut e = Engine::new(SR as f32);
        let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
        e.command(Cmd::Deck { part: 7, set: Some(DeckSet { filter, res, eq, ..DeckSet::plain(sample(), 1.0, 2.0) }) });
        let f = e.frame() as f64;
        e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.5 }) });
        let x = run(&mut e, 0.6);
        rms(&x[9600..])
    };
    let flat = level(0., 0., [1.; 3]);
    for (name, f, r, eq, lo, hi) in [("filter off, flat", 0f32, 0f32, [1f32; 3], 0.9, 1.1), ("low-pass to 80 Hz", -1., 0., [1.; 3], 0., 0.05), ("high-pass to 10 kHz", 1., 0.5, [1.; 3], 0., 0.05),
        ("low-pass halfway, resonant", -0.5, 0.8, [1.; 3], 0.3, 3.), ("mid killed", 0., 0., [1., 0., 1.], 0., 0.25), ("low killed", 0., 0., [0., 1., 1.], 0.7, 1.1)] {
        let v = level(f, r, eq) / flat;
        check(&format!("deck {name}"), v >= lo && v <= hi, format!("{v:.3} of the plain level"));
    }
    if !ok { std::process::exit(1) }
    println!("all ok");
}
