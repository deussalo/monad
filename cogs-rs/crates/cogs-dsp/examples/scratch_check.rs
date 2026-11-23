//! A hand on a deck, as the app sends it: the finger's place once a UI frame (60 Hz, with jitter), each stamped a
//! touch delay ahead of the audio. The playhead must follow the finger smoothly: as many reversals as the finger makes
//! (not a buzz of them at the frame rate), no clicks, a finger at rest holds the record still, and letting go runs on
//! into the motor's program without a jump.
//!   cargo run -p cogs-dsp --release --example scratch_check
use cogs_dsp::{Cmd, DeckProg, DeckSet, Engine, Sample};
use std::sync::Arc;

const SR: f64 = 48000.;
const BLOCK: usize = 192;
const D: f64 = 0.025;

fn sample() -> Arc<Sample> {
    let sr = 44100.;
    let n = (4. * sr) as usize;
    let l: Vec<f32> = (0..n).map(|i| (0.5 * (i as f64 / sr * 440. * std::f64::consts::TAU).sin()) as f32).collect();
    Arc::new(Sample { r: l.clone(), l, sr })
}

struct Run { ph: Vec<f64>, out: Vec<f32> }

/// Drive a deck by a finger for `secs`: `finger(t)` is its phase (turns), `rest_at` lifts it then (None: still down).
fn scratch(finger: &dyn Fn(f64) -> f64, secs: f64, ui_hz: f64, lift: Option<f64>, after: f64) -> Run {
    let mut e = Engine::new(SR as f32);
    let mut sp = cogs_dsp::SpaceParams::default(); sp.verb.set("wet", 0.); e.command(Cmd::Space(sp));
    e.command(Cmd::Deck { part: 7, set: Some(DeckSet { sample: sample(), start: 1.0, len: 2.0, hold: false, level: 1.0, pan: 0.0, pitch: 0.0, mips: None, filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
    // the motor plays it at its own speed first
    let f = e.frame() as f64;
    e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: 0., rate: 0.5 }) });
    let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
    for _ in 0..50 { e.process(&mut l, &mut r) }
    let t_start = e.frame() as f64 / SR;
    let base = e.deck_phase(7).unwrap();
    let mut run = Run { ph: Vec::new(), out: Vec::new() };
    let mut rng = 0x1234_5678u64;
    let mut next_ui = 0.0;
    let mut lifted = false;
    let total = secs + after;
    while (e.frame() as f64 / SR) - t_start < total {
        let t = e.frame() as f64 / SR - t_start;
        // a UI frame now: where the finger is, stamped ahead
        if t >= next_ui && !lifted {
            rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17;
            let jit = (rng % 1000) as f64 / 1000. * 0.004;
            let up = lift.map_or(false, |lt| t >= lt);
            let at = e.frame() as f64 + D * SR;
            e.command(Cmd::DeckTouch { part: 7, f: at, ph: base + finger(t), release: up });
            if up {
                lifted = true;
                // the train's program follows a few ms later, as the sync step sends it
                let f = e.frame() as f64 + 0.01 * SR;
                e.command(Cmd::DeckPos { part: 7, prog: Some(DeckProg { f0: f, ph0: base + finger(t) + 0.5 * (D + 0.01), rate: 0.5 }) });
            }
            next_ui += 1. / ui_hz + jit - 0.002;
        }
        // the audio in 4 ms pieces, the playhead after each 16 frames
        for _ in 0..(BLOCK / 16) {
            let (mut a, mut b) = ([0f32; 16], [0f32; 16]);
            e.process(&mut a, &mut b);
            run.ph.push(e.deck_phase(7).unwrap() - base);
            run.out.extend_from_slice(&a);
        }
        let _ = (&mut l, &mut r);
    }
    run
}

fn reversals(ph: &[f64], from: usize, to: usize) -> usize {
    let mut n = 0; let mut sign = 0f64;
    for w in ph[from..to].windows(2) {
        let dv = w[1] - w[0];
        if dv.abs() < 1e-7 { continue }
        let sg = dv.signum();
        if sign != 0. && sg != sign { n += 1 }
        sign = sg;
    }
    n
}
fn worst_step(x: &[f32]) -> f64 { x.windows(2).map(|p| (p[1] - p[0]).abs() as f64).fold(0., f64::max) }

fn main() {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| { println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" }); ok &= pass };
    let per_s = SR / 16.;
    for ui in [60., 120.] {
        // a baby scratch: 36 degrees of disc back and forth, 2.25 times a second: 6 reversals in 1.33 s
        let baby = |t: f64| 0.05 * (1. - (t * 2.25 * std::f64::consts::TAU).cos());
        let r = scratch(&baby, 1.5, ui, None, 0.);
        let (a, b) = ((0.05 * per_s) as usize, ((0.05 + 4. / 4.5) * per_s) as usize);
        let n = reversals(&r.ph, a, b);
        check(&format!("baby scratch at {ui} Hz: reversals as the finger's (4)"), n <= 5 && n >= 4, format!("{n}"));
        let step = worst_step(&r.out[(0.05 * SR) as usize..]);
        check(&format!("baby scratch at {ui} Hz: no clicks"), step < 0.2, format!("largest step {step:.3}"));
        // a scribble: 10 degrees at 8 Hz
        let scrib = |t: f64| 0.014 * (1. - (t * 8. * std::f64::consts::TAU).cos());
        let r = scratch(&scrib, 1.0, ui, None, 0.);
        let n = reversals(&r.ph, (0.05 * per_s) as usize, ((0.05 + 0.5) * per_s) as usize);
        check(&format!("scribble at {ui} Hz: reversals as the finger's (8)"), (7..=9).contains(&n), format!("{n}"));
    }
    // a drag at a turn a second, then the finger rests: the record stops where the finger is
    let drag = |t: f64| if t < 0.5 { t } else { 0.5 };
    let r = scratch(&drag, 1.2, 60., None, 0.);
    let tail = &r.ph[(0.7 * per_s) as usize..];
    let (lo, hi) = tail.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let over = (hi - 0.5).max(0.5 - lo) * 2.0 * 1000.;
    check("finger at rest: the record holds there", over < 2., format!("off by {over:.2} ms of sample, moved {:.3} ms", (hi - lo) * 2000.));
    let quiet = r.out[(1.0 * SR) as usize..].iter().map(|v| (*v as f64).abs()).fold(0., f64::max);
    check("finger at rest: silent", quiet < 1e-3, format!("peak {quiet:.2e}"));
    // a scratch, let go: back to the motor's speed, no click, no jump
    let baby = |t: f64| 0.05 * (1. - (t * 2.25 * std::f64::consts::TAU).cos());
    let r = scratch(&baby, 0.6, 60., Some(0.6), 1.0);
    let step = worst_step(&r.out[(0.05 * SR) as usize..]);
    check("let go: no clicks", step < 0.2, format!("largest step {step:.3}"));
    let n = r.ph.len();
    let rate = (r.ph[n - 1] - r.ph[n - 1 - (0.2 * per_s) as usize]) / 0.2;
    check("let go: back at the motor's speed", (rate - 0.5).abs() < 0.01, format!("{rate:.3} turns/s"));
    if !ok { std::process::exit(1) }
    println!("all ok");
}
