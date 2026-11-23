//! A dozen-plus decks at once, re-pitched and scrubbed (a new position every 10 ms each), by program (as a motor's
//! changes of speed come) and by hand (touch points, the pitch shifter bypassed): how much of real time the engine takes.
//!   cargo run -p cogs-dsp --release --example deck_bench
use cogs_dsp::{Cmd, DeckProg, DeckSet, Engine, Sample};
use std::sync::Arc;
fn main() {
    let sr = 48000.;
    let n = (8. * 44100.) as usize;
    let l: Vec<f32> = (0..n).map(|i| ((i as f64 / 44100. * 220. * std::f64::consts::TAU).sin() * 0.3) as f32).collect();
    let smp = Arc::new(Sample { r: l.clone(), l, sr: 44100. });
    let mips = Arc::new(cogs_dsp::Mips::build(&smp, 0.4, 2.6));
    for hand in [false, true] { for decks in [1usize, 12, 24, 32] {
        let mut e = Engine::new(sr as f32);
        for d in 0..decks as u32 {
            e.command(Cmd::Deck { part: d, set: Some(DeckSet { sample: smp.clone(), start: 0.5, len: 2.0, hold: d % 2 == 0, level: 0.1, pan: 0., pitch: (d % 7) as f32 - 3., mips: Some(mips.clone()), filter: 0.0, res: 0.0, eq: [1.0; 3], keylock: false, onsets: None, md: Default::default() }) });
        }
        let (mut a, mut b) = (vec![0f32; 128], vec![0f32; 128]);
        let secs = 5.0;
        let t = std::time::Instant::now();
        for q in 0..(secs * sr / 128.) as usize {
            if q % 4 == 0 {
                let f = e.frame() as f64;
                let tt = q as f64 * 128. / sr;
                for d in 0..decks as u32 {
                    let ph = 0.3 + 0.1 * (tt * (3. + d as f64 * 0.2)).sin();
                    let rate = 0.1 * (3. + d as f64 * 0.2) * (tt * (3. + d as f64 * 0.2)).cos();
                    if hand { e.command(Cmd::DeckTouch { part: d, f: f + 0.02 * sr, ph, release: false }) }
                    else { e.command(Cmd::DeckPos { part: d, prog: Some(DeckProg { f0: f, ph0: ph, rate }) }) }
                }
            }
            e.process(&mut a, &mut b);
        }
        let el = t.elapsed().as_secs_f64();
        println!("{decks:2} decks scrubbed {} and re-pitched: {:.1}% of real time", if hand { "by hand   " } else { "by program" }, el / secs * 100.);
    } }
}
