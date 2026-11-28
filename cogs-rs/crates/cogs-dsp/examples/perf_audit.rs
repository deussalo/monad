//! Subsystem micro-benchmarks for cogs-dsp at 48 kHz: ns/sample, us/block (128f), % real-time, and worst-case spikes.
//!   cargo run -p cogs-dsp --release --example perf_audit
use cogs_dsp::{
    climax::{Climax, ClimaxParams},
    deck::{DeckProg, DeckSet, Mips, Sample},
    drums::{DrumKind, DrumVoice},
    fields::FieldParams,
    master::{Compressor, Distant},
    modal::ModalVoice,
    onset,
    patch::WavePatch,
    tap::Taps,
    verb::{Verb, VerbParams, V_COLOR, V_MODE, V_SHIMMER, V_WET},
    Cmd, CompiledPatch, Engine, Sends, SpaceParams, BLOCK,
};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

const SR: f64 = 48_000.0;
const SECS: f64 = 2.0;
const BLOCKS: usize = (SECS * SR / BLOCK as f64) as usize;

struct BenchResult {
    avg_ns_per_sample: f64,
    pct_rt: f64,
    p50_us: f64,
    p99_us: f64,
    max_us: f64,
}

fn measure_blocks(blocks: usize, mut f: impl FnMut(usize)) -> BenchResult {
    // warm up
    for i in 0..16 { f(i); }
    let mut times = Vec::with_capacity(blocks);
    let t_all = Instant::now();
    for i in 0..blocks {
        let t0 = Instant::now();
        f(i);
        times.push(t0.elapsed().as_nanos() as f64 / 1000.0);
    }
    let total_ns = t_all.elapsed().as_nanos() as f64;
    let total_samples = (blocks * BLOCK) as f64;
    let avg_ns_per_sample = total_ns / total_samples;
    let pct_rt = (total_ns / 1e9) / (total_samples / SR) * 100.0;
    times.sort_by(f64::total_cmp);
    let p50_us = times[times.len() / 2];
    let p99_us = times[(times.len() * 99) / 100];
    let max_us = *times.last().unwrap_or(&0.0);
    BenchResult { avg_ns_per_sample, pct_rt, p50_us, p99_us, max_us }
}

fn print_row(name: &str, r: BenchResult) {
    println!(
        "  {name:<42} {:7.1} ns/smp | {:5.2}% RT | blk(128f) p50 {:6.1} us  p99 {:6.1} us  max {:7.1} us",
        r.avg_ns_per_sample, r.pct_rt, r.p50_us, r.p99_us, r.max_us
    );
}

fn make_sine_buf(len: usize, amp: f32) -> (Vec<f32>, Vec<f32>) {
    let l: Vec<f32> = (0..len).map(|i| amp * ((i as f64 * 0.037).sin() as f32)).collect();
    let r: Vec<f32> = (0..len).map(|i| amp * ((i as f64 * 0.053).cos() as f32)).collect();
    (l, r)
}

fn make_sample(secs: f64, sr: f64) -> Arc<Sample> {
    let n = (secs * sr) as usize;
    let mut l = Vec::with_capacity(n);
    let mut r = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / sr;
        // percussive impulses every 0.5 s + tonal chord so onsets & harmonics exist
        let beat = t % 0.5;
        let hit = if beat < 0.03 { (-beat * 90.0).exp() * (t * 1800.0).sin() } else { 0.0 };
        let tone = 0.25 * (t * 220.0 * std::f64::consts::TAU).sin()
            + 0.15 * (t * 330.0 * std::f64::consts::TAU).sin();
        l.push((tone + 0.5 * hit) as f32);
        r.push((tone * 0.9 + 0.5 * hit) as f32);
    }
    Arc::new(Sample { l, r, sr })
}

fn raw_engine() -> Engine {
    let mut e = Engine::new(SR as f32);
    e.set_raw(true);
    let mut sp = SpaceParams::default();
    sp.verb.0[V_WET] = 0.0;
    e.command(Cmd::Space(sp));
    e
}

fn main() {
    println!("=== cogs-dsp subsystem micro-benchmarks (48 kHz, 128-frame blocks = 2667 us budget) ===\n");

    let (src_l, src_r) = make_sine_buf(BLOCK, 0.5);
    let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);

    println!("[1] Master chain & bus stages (isolated)");
    {
        let mut comp = Compressor::new(SR, -10., 8., 3.5, 0.015, 0.3);
        print_row("master::Compressor (active, 0.5 amp)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&src_l); r.copy_from_slice(&src_r);
            comp.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    {
        let mut comp = Compressor::new(SR, -10., 8., 3.5, 0.015, 0.3);
        let (ql, qr) = make_sine_buf(BLOCK, 0.01);
        print_row("master::Compressor (below thresh)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&ql); r.copy_from_slice(&qr);
            comp.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    {
        let mut cl = Climax::new(SR);
        print_row("climax::Climax (default ON, 2x OS)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&src_l); r.copy_from_slice(&src_r);
            cl.run(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    {
        let mut cl = Climax::new(SR);
        let mut p = ClimaxParams::default();
        p.0[7] = 5.0; p.0[9] = 5.0; // low + high shelf boosts active
        cl.set(&p);
        print_row("climax::Climax (all shelves+excite ON)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&src_l); r.copy_from_slice(&src_r);
            cl.run(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    {
        let mut dist = Distant::new(SR);
        print_row("master::Distant (open 20 kHz, idle)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&src_l); r.copy_from_slice(&src_r);
            dist.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
        dist.target = 2000.0;
        print_row("master::Distant (sweeping -> 2 kHz)", measure_blocks(BLOCKS, |_| {
            l.copy_from_slice(&src_l); r.copy_from_slice(&src_r);
            dist.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    for (label, mode, color, shim) in [
        ("verb::Verb (default room, 1980s)", 0., 1., 0.),
        ("verb::Verb (1970s 2x decimated)", 0., 0., 0.),
        ("verb::Verb (NOW + shimmer 0.5)", 0., 2., 0.5),
        ("verb::Verb (Sanctuary mode 6)", 6., 1., 0.),
    ] {
        let mut vp = SpaceParams::default().verb;
        vp.0[V_MODE] = mode; vp.0[V_COLOR] = color; vp.0[V_SHIMMER] = shim;
        let mut v = Verb::new(SR, &vp);
        print_row(label, measure_blocks(BLOCKS, |_| {
            l.fill(0.); r.fill(0.);
            v.process(&src_l, &src_r, &mut l, &mut r, BLOCK);
            black_box((l[0], r[0]));
        }));
    }

    println!("\n[2] Glow analysis taps (audio-thread SPSC producer; FFT runs off-thread in TapAnalyser)");
    for ntaps in [1usize, 4, 8, 16, 32] {
        let mut taps = Taps::new(SR);
        let rx = taps.take_consumer().expect("tap consumer");
        let mut analyser = cogs_dsp::tap::TapAnalyser::new(SR, rx);
        for _ in 0..16 {
            for t in 0..ntaps as u32 { taps.add(t, 0, &src_l, &src_r); }
            taps.end_block(BLOCK);
            analyser.drain();
        }
        let mut times = Vec::with_capacity(BLOCKS);
        let mut total_ns = 0.0f64;
        for i in 0..BLOCKS {
            let t0 = Instant::now();
            for t in 0..ntaps as u32 { taps.add(t, 0, &src_l, &src_r); }
            taps.end_block(BLOCK);
            let ns = t0.elapsed().as_nanos() as f64;
            total_ns += ns;
            times.push(ns / 1000.0);
            if i % 4 == 3 { let _ = black_box(analyser.drain()); }
        }
        let total_samples = (BLOCKS * BLOCK) as f64;
        times.sort_by(f64::total_cmp);
        print_row(&format!("tap::Taps audio-thread ({ntaps:2} taps)"), BenchResult {
            avg_ns_per_sample: total_ns / total_samples,
            pct_rt: (total_ns / 1e9) / (total_samples / SR) * 100.0,
            p50_us: times[times.len() / 2],
            p99_us: times[(times.len() * 99) / 100],
            max_us: *times.last().unwrap_or(&0.0),
        });
    }

    println!("\n[3] Wave synth voices & FX racks (Engine raw, dry only)");
    for (preset, nvoices) in [
        ("pluck", 1usize),
        ("pluck", 8),
        ("pluck", 16),
        ("pad", 8),
        ("lead", 8),
        ("bass", 8),
        ("sub", 8),
    ] {
        let mut e = raw_engine();
        let wp = WavePatch::preset(preset).unwrap_or_else(|| WavePatch::preset("pluck").unwrap());
        let cp = Arc::new(CompiledPatch::compile(&wp, None));
        e.command(Cmd::Patch { part: 1, patch: cp });
        for v in 0..nvoices {
            e.command(Cmd::Note {
                at: 0, part: 1, key: 100 + v as u32, midi: 48.0 + (v as f32) * 2.0,
                amp: 0.25, vel: 0.8, pan: 0.0, hold: 10.0, dark: 0.0, sends: Sends::default(),
            });
        }
        print_row(&format!("wave preset={preset:<6} x{nvoices:2} voices"), measure_blocks(BLOCKS, |_| {
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }

    println!("\n[4] Modal synth & Drums & Fields (Engine raw)");
    for nv in [1usize, 8, 16, 32] {
        let mut e = raw_engine();
        let mv = ModalVoice::from_json(&serde_json::json!({"partials": 16, "decay": 4.0}));
        for v in 0..nv {
            e.command(Cmd::Modal {
                at: 0, key: 200 + v as u32, voice: mv, midi: 48.0 + v as f32,
                amp: 0.2, pan: 0.0, x: 0.8, hold: 10.0, dark: 0.0, sends: Sends::default(),
            });
        }
        print_row(&format!("modal (16 partials) x{nv:2} voices"), measure_blocks(BLOCKS, |_| {
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    {
        let mut e = raw_engine();
        let kick = DrumVoice::new(DrumKind::Kick);
        let snare = DrumVoice::new(DrumKind::Snare);
        let hat = DrumVoice::new(DrumKind::Hat);
        print_row("drums (4 active hits retriggered)", measure_blocks(BLOCKS, |i| {
            if i % 8 == 0 {
                let f = e.frame();
                e.command(Cmd::Drum { at: f, voice: kick, amp: 0.5, pan: 0., dark: 0., sends: Sends::default() });
                e.command(Cmd::Drum { at: f, voice: snare, amp: 0.4, pan: 0., dark: 0., sends: Sends::default() });
                e.command(Cmd::Drum { at: f, voice: hat, amp: 0.3, pan: 0., dark: 0., sends: Sends::default() });
            }
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    for (label, mode_json) in [
        ("field: delay (1 active slot)", serde_json::json!({"mode":"delay","mix":1.0,"fb":0.5})),
        ("field: distort (1 active slot)", serde_json::json!({"mode":"distort","drive":0.7,"kind":0})),
        ("field: reverb (1 active slot)", serde_json::json!({"mode":"reverb","decay":2.5,"mix":1.0})),
    ] {
        let mut e = raw_engine();
        e.command(Cmd::Field { slot: 0, params: Some(FieldParams::from_json(&mode_json)) });
        let wp = WavePatch::preset("pad").unwrap();
        e.command(Cmd::Patch { part: 1, patch: Arc::new(CompiledPatch::compile(&wp, None)) });
        let mut sends = Sends::default(); sends.amt[0] = 0.8; sends.dry = 0.2;
        e.command(Cmd::Note { at: 0, part: 1, key: 1, midi: 52.0, amp: 0.4, vel: 0.8, pan: 0., hold: 10.0, dark: 0., sends });
        print_row(label, measure_blocks(BLOCKS, |_| {
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }

    println!("\n[5] Decks & Keylock (Engine raw, 44.1 kHz sample on 48 kHz engine)");
    let smp = make_sample(8.0, 44_100.0);
    let mips = Arc::new(Mips::build(&smp, 0.4, 2.6));
    let ons = Arc::new(onset::detect(&smp));

    let deck_cases: Vec<(&str, f64, DeckSet)> = vec![
        ("deck: 1x normal (no EQ/flt/pitch)", 0.5, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 2.5x fast (mips + log2)", 1.25, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 0.5x slow (powf level)", 0.25, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 1x + isolator EQ active", 0.5, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.5, 0.8, 0.0], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 1x + DJ filter active (-0.5)", 0.5, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.,
            mips: Some(mips.clone()), filter: -0.5, res: 0.5, eq: [1.; 3], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 1x + WSOLA pitch +5st (no KL)", 0.5, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 5.0,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: false, onsets: None, md: Default::default(),
        }),
        ("deck: 1x + Keylock ON (steady state)", 0.6, DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.0,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: true, onsets: Some(ons.clone()), md: Default::default(),
        }),
    ];
    for (label, rate, set) in deck_cases {
        let mut e = raw_engine();
        e.command(Cmd::Deck { part: 10, set: Some(set) });
        e.command(Cmd::DeckPos { part: 10, prog: Some(DeckProg { f0: 0., ph0: 0., rate }) });
        print_row(label, measure_blocks(BLOCKS, |_| {
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }
    // Keylock first-block prime spike (4 grains in one block!)
    {
        let mut e = raw_engine();
        e.command(Cmd::Deck { part: 10, set: Some(DeckSet {
            sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.8, pan: 0., pitch: 0.0,
            mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: true, onsets: Some(ons.clone()), md: Default::default(),
        }) });
        e.command(Cmd::DeckPos { part: 10, prog: Some(DeckProg { f0: 0., ph0: 0., rate: 0.6 }) });
        let t0 = Instant::now();
        e.process(&mut l, &mut r);
        let prime_us = t0.elapsed().as_nanos() as f64 / 1000.0;
        println!("  {:<42} FIRST BLOCK (4-grain prime spike): {:7.1} us ({:.1}% of 2667 us budget)", "deck: Keylock prime (1st block)", prime_us, prime_us / 2667.0 * 100.0);
    }
    // 4 keylock decks simultaneously
    {
        let mut e = raw_engine();
        for d in 0..4u32 {
            e.command(Cmd::Deck { part: 10 + d, set: Some(DeckSet {
                sample: smp.clone(), start: 0.5, len: 2.0, hold: false, level: 0.3, pan: 0., pitch: d as f32,
                mips: Some(mips.clone()), filter: 0., res: 0., eq: [1.; 3], keylock: true, onsets: Some(ons.clone()), md: Default::default(),
            }) });
            e.command(Cmd::DeckPos { part: 10 + d, prog: Some(DeckProg { f0: 0., ph0: d as f64 * 0.2, rate: 0.55 + d as f64 * 0.05 }) });
        }
        print_row("deck: 4x Keylock decks simultaneous", measure_blocks(BLOCKS, |_| {
            e.process(&mut l, &mut r);
            black_box((l[0], r[0]));
        }));
    }

    println!("\n[6] Sync-thread / Load-time operations (note: Mips::build runs UNDER sh.world.lock()!)");
    let long_smp = make_sample(22.0, 44_100.0);
    for len_s in [2.0f64, 5.0, 10.0, 20.0] {
        let t0 = Instant::now();
        let m = Mips::build(&long_smp, 0.5, 0.5 + len_s);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(&m);
        println!("  Mips::build ({len_s:4.1} s stereo @ 44.1 kHz): {:7.2} ms", ms);
    }
    {
        let t0 = Instant::now();
        let o = onset::detect(&long_smp);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("  onset::detect (22.0 s stereo):           {:7.2} ms ({} onsets)", ms, o.len());
    }
    {
        let wp = WavePatch::preset("pad").unwrap();
        let t0 = Instant::now();
        for _ in 0..10 {
            black_box(CompiledPatch::compile(&wp, None));
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;
        println!("  CompiledPatch::compile (pad, cold):      {:7.2} ms", ms);
    }
}
