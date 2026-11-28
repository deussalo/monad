//! Tap spectrum analyser micro-benchmark (48 kHz, 128-frame blocks = 2667 us budget).
//!   cargo run -p cogs-dsp --release --example tap_bench
use cogs_dsp::{
    tap::{TapAnalyser, Taps},
    BLOCK,
};
use std::hint::black_box;
use std::time::Instant;

const SR: f64 = 48_000.0;
const SECS: f64 = 2.0;
const BLOCKS: usize = (SECS * SR / BLOCK as f64) as usize;

struct BenchResult {
    avg_ns_per_sample: f64,
    avg_us_per_blk: f64,
    pct_rt: f64,
    p50_us: f64,
    p99_us: f64,
    max_us: f64,
}

fn measure_blocks(blocks: usize, mut pre: impl FnMut(usize), mut f: impl FnMut(usize)) -> BenchResult {
    for i in 0..32 {
        pre(i);
        f(i);
    }
    let mut times = Vec::with_capacity(blocks);
    let mut total_ns = 0.0_f64;
    for i in 0..blocks {
        pre(i);
        let t0 = Instant::now();
        f(i);
        let ns = t0.elapsed().as_nanos() as f64;
        total_ns += ns;
        times.push(ns / 1000.0);
    }
    let total_samples = (blocks * BLOCK) as f64;
    let avg_ns_per_sample = total_ns / total_samples;
    let avg_us_per_blk = total_ns / blocks as f64 / 1000.0;
    let pct_rt = (total_ns / 1e9) / (total_samples / SR) * 100.0;
    times.sort_by(f64::total_cmp);
    let p50_us = times[times.len() / 2];
    let p99_us = times[(times.len() * 99) / 100];
    let max_us = *times.last().unwrap_or(&0.0);
    BenchResult { avg_ns_per_sample, avg_us_per_blk, pct_rt, p50_us, p99_us, max_us }
}

fn print_row(name: &str, r: BenchResult) {
    println!(
        "  {name:<44} {:7.1} ns/smp | {:6.2} us/blk | {:5.2}% RT | p50 {:6.1} us  p99 {:6.1} us  max {:7.1} us",
        r.avg_ns_per_sample, r.avg_us_per_blk, r.pct_rt, r.p50_us, r.p99_us, r.max_us
    );
}

fn main() {
    let src_l: Vec<f32> = (0..BLOCK).map(|i| 0.5 * ((i as f64 * 0.037).sin() as f32)).collect();
    let src_r: Vec<f32> = (0..BLOCK).map(|i| 0.5 * ((i as f64 * 0.053).cos() as f32)).collect();

    println!("=== tap_bench AFTER (off-thread SPSC + packed FFT + f32 FMA LP + fast_log2, 48 kHz / 128f) ===");

    println!("\n[A] Audio thread (tap::Taps) with active 60 Hz UI consumer draining:");
    for ntaps in [1usize, 4, 8, 12, 16, 24, 32] {
        let mut taps = Taps::new(SR);
        let mut an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        let mut drained = false;
        let r = measure_blocks(
            BLOCKS,
            |i| {
                // Drain outside audio-thread timing every 6 blocks (~62.5 Hz) so ring stays live
                if i % 6 == 0 {
                    drained = an.drain();
                    black_box(drained);
                }
            },
            |_| {
                for t in 0..ntaps as u32 {
                    taps.add(t, 0, &src_l, &src_r);
                }
                taps.end_block(BLOCK);
                black_box(taps.accepting());
            },
        );
        print_row(&format!("audio tap::Taps ({ntaps:2} live taps)"), r);
    }
    // 32 silent-but-claimed taps (claimed before silence, still within QUIET_FRAMES)
    {
        let mut taps = Taps::new(SR);
        let mut an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        for t in 0..32u32 {
            taps.add(t, 0, &src_l, &src_r);
        }
        taps.end_block(BLOCK);
        an.drain();
        let r = measure_blocks(
            128,
            |i| {
                if i % 6 == 0 {
                    black_box(an.drain());
                }
            },
            |_| {
                taps.end_block(BLOCK);
                black_box(taps.accepting());
            },
        );
        print_row("audio tap::Taps (32 silent-but-claimed)", r);
    }
    // 32 live taps with screen off / consumer stopped draining (ring full -> auto-skip)
    {
        let mut taps = Taps::new(SR);
        let _an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        for _ in 0..48 {
            for t in 0..32u32 {
                taps.add(t, 0, &src_l, &src_r);
            }
            taps.end_block(BLOCK);
        }
        assert!(!taps.accepting());
        let r = measure_blocks(
            BLOCKS,
            |_| {},
            |_| {
                for t in 0..32u32 {
                    taps.add(t, 0, &src_l, &src_r);
                }
                taps.end_block(BLOCK);
                black_box(taps.accepting());
            },
        );
        print_row("audio tap::Taps (32 live, screen off/full)", r);
    }

    println!("\n[B] UI thread (TapAnalyser::drain every 6 blocks = 62.5 Hz, per-frame drain time):");
    for ntaps in [1usize, 4, 8, 12, 16, 24, 32] {
        let mut taps = Taps::new(SR);
        let mut an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        let frames = BLOCKS / 6;
        let mut times = Vec::with_capacity(frames);
        for _ in 0..8 {
            for _ in 0..6 {
                for t in 0..ntaps as u32 {
                    taps.add(t, 0, &src_l, &src_r);
                }
                taps.end_block(BLOCK);
            }
            black_box(an.drain());
        }
        let mut total_ns = 0.0;
        for _ in 0..frames {
            for _ in 0..6 {
                for t in 0..ntaps as u32 {
                    taps.add(t, 0, &src_l, &src_r);
                }
                taps.end_block(BLOCK);
            }
            let t0 = Instant::now();
            let ch = an.drain();
            let ns = t0.elapsed().as_nanos() as f64;
            black_box((ch, an.out()[0].bands[0]));
            total_ns += ns;
            times.push(ns / 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let avg_us = total_ns / frames as f64 / 1000.0;
        let p50 = times[times.len() / 2];
        let p99 = times[(times.len() * 99) / 100];
        let max = *times.last().unwrap_or(&0.0);
        println!(
            "  UI TapAnalyser ({ntaps:2} live, 60 Hz drain)        avg {:6.1} us/frame | p50 {:6.1} us  p99 {:6.1} us  max {:7.1} us",
            avg_us, p50, p99, max
        );
    }
    // 32 silent-but-claimed on UI thread (after LP flush)
    {
        let mut taps = Taps::new(SR);
        let mut an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        for t in 0..32u32 {
            taps.add(t, 0, &src_l, &src_r);
        }
        taps.end_block(BLOCK);
        an.drain();
        for _ in 0..16 {
            taps.end_block(BLOCK);
        }
        an.drain(); // LP flushed
        let frames = 24;
        let mut times = Vec::with_capacity(frames);
        let mut total_ns = 0.0;
        for _ in 0..frames {
            for _ in 0..6 {
                taps.end_block(BLOCK);
            }
            let t0 = Instant::now();
            let ch = an.drain();
            let ns = t0.elapsed().as_nanos() as f64;
            black_box(ch);
            total_ns += ns;
            times.push(ns / 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!(
            "  UI TapAnalyser (32 silent-claimed, flushed)    avg {:6.2} us/frame | p50 {:6.2} us  p99 {:6.2} us  max {:7.2} us",
            total_ns / frames as f64 / 1000.0,
            times[times.len() / 2],
            times[(times.len() * 99) / 100],
            times.last().unwrap_or(&0.0)
        );
    }

    println!("\n[C] Web AudioWorklet total (audio Taps every blk + TapAnalyser drain every 8th quantum):");
    for ntaps in [1usize, 4, 8, 12, 16, 24, 32] {
        let mut taps = Taps::new(SR);
        let mut an = TapAnalyser::new(SR, taps.take_consumer().unwrap());
        let r = measure_blocks(
            BLOCKS,
            |_| {},
            |i| {
                for t in 0..ntaps as u32 {
                    taps.add(t, 0, &src_l, &src_r);
                }
                taps.end_block(BLOCK);
                if i % 8 == 7 {
                    black_box(an.drain());
                }
            },
        );
        print_row(&format!("web total ({ntaps:2} live taps, 8th-q drain)"), r);
    }
}
