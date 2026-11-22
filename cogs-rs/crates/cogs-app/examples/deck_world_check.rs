//! A turntable in a world, through the app's own audio path: the default machine's disc made a deck disc playing a
//! 440 Hz sample, its loop as long as one turn of the disc takes, plays 440 Hz while the disc turns; paused, a vinyl
//! deck goes quiet. Then a loop roll: a sample at 440 Hz for the loop's first eighth and 880 Hz after; rolled by 8 only
//! 440 sounds, at the same rate; let go, the whole loop plays on where the disc is (slip).
//!   cargo run -p cogs-app --release --example deck_world_check
use cogs::link::{AudioSide, QUANTUM};
use cogs_dsp::Sample;
use cogs_sim::World;
use serde_json::{json, Value};
use std::f64::consts::TAU;

const SR: f64 = 48000.;
fn hz(x: &[f32]) -> f64 { x.windows(2).filter(|p| (p[0] >= 0.) != (p[1] >= 0.)).count() as f64 / 2. / (x.len() as f64 / SR) }
fn rms(x: &[f32]) -> f64 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() }

fn main() {
    let mut j: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    j["SPACE"]["wet"] = json!(0);
    let rid = j["readers"][0]["id"].as_u64().unwrap() as u32;
    // everything else quiet: only the turntable sounds
    for k in ["pads", "strings", "pits"] { j[k] = json!([]); }
    for (i, r) in j["readers"].as_array_mut().unwrap().iter_mut().enumerate() { if i > 0 { r["voice"] = json!({"kind":"kick","level":0}) } }
    let probe = World::from_str(&j.to_string()).unwrap();
    let on = probe.readers[0].on.unwrap();
    let w = probe.cog(on).unwrap().w;
    let turn = TAU / w.abs();
    println!("disc {on} turns once in {turn:.3} s");
    // the disc under the reader becomes a deck disc; the reader stays as it was, a stylus now
    j["readers"][0]["voice"]["level"] = json!(1);
    for c in j["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) {
        c["track"]["dots"] = json!([]);
        c["track"]["deck"] = json!({"sample":"tone","start":0.5,"len":turn,"hold":false,"flip": w < 0.,"level":1});
    } }
    let mut world = World::from_str(&j.to_string()).unwrap();
    world.set_paused(false);
    println!("deck {:?} on_ix {:?}", world.cogs[world.readers[0].on_ix.unwrap()].deck(), world.readers[0].on_ix);
    world.decks(&mut |m| println!("deck {m:?}"));
    let back = World::from_str(&cogs::link::world_message(&world)).ok();
    println!("msg roundtrip ok: {}", back.is_some());
    let mut a = AudioSide::new(SR as f32);
    let ssr = 44100.;
    let l: Vec<f32> = (0..(ssr * (turn + 2.)) as usize).map(|i| (0.5 * (i as f64 / ssr * 440. * TAU).sin()) as f32).collect();
    a.sh.add_sample("tone", Sample { r: l.clone(), l, sr: ssr });
    a.message(&cogs::link::world_message(&world));
    let mut out = Vec::new();
    for k in 0..(3.0 * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); out.extend_from_slice(&a.l[..QUANTUM]); }
    let s = &out[(1.0 * SR) as usize..];
    let (f, level) = (hz(s), rms(s));
    let mut ok = (f - 440.).abs() < 6. && level > 0.05;
    println!("{} turning: {f:.1} Hz, rms {level:.3}", if ok { "ok  " } else { "FAIL" });
    a.message(r#"{"type":"pause","paused":true}"#);
    let _ = rid;
    ok &= roll_check(&j, on, turn);
    if !ok { std::process::exit(1) }
    println!("all ok");
}

/// The loop roll through the audio path: rolled by 8, only the loop's first eighth (440 Hz) sounds; let go, each
/// moment sounds what the whole loop has at the disc's place then.
fn roll_check(j: &Value, on: u32, turn: f64) -> bool {
    let mut j = j.clone();
    for c in j["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) {
        c["track"]["deck"]["sample"] = json!("steps");
        c["track"]["deck"]["roll"] = json!(8);
    } }
    let mut world = World::from_str(&j.to_string()).unwrap();
    world.set_paused(false);
    let ci = world.readers[0].on_ix.unwrap();
    let t_start = world.clock.sim_t;
    let mut a = AudioSide::new(SR as f32);
    let ssr = 44100.;
    let edge = 0.5 + turn / 8.;
    let l: Vec<f32> = (0..(ssr * (turn + 2.)) as usize).map(|i| { let t = i as f64 / ssr; let f = if t >= 0.5 && t < edge { 440. } else { 880. }; (0.5 * (t * f * TAU).sin()) as f32 }).collect();
    a.sh.add_sample("steps", Sample { r: l.clone(), l, sr: ssr });
    a.message(&cogs::link::world_message(&world));
    let mut out = Vec::new();
    let mut k = 0usize;
    let mut run = |a: &mut AudioSide, out: &mut Vec<f32>, secs: f64| { for _ in 0..(secs * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); out.extend_from_slice(&a.l[..QUANTUM]); k += 1; } };
    run(&mut a, &mut out, 2.0);
    let win = (0.02 * SR) as usize;
    let rolled: Vec<f64> = out[(0.3 * SR) as usize..].chunks(win).filter(|c| c.len() == win).map(hz).collect();
    let near = |f: f64, g: f64| (f - g).abs() < 60.;
    // (a window over the slice's seam, every half second here, counts a few crossings more: none may be 880)
    let n440 = rolled.iter().filter(|&&f| near(f, 440.)).count();
    let n880 = rolled.iter().filter(|&&f| near(f, 880.)).count();
    let level = rms(&out[(0.3 * SR) as usize..]);
    if std::env::var("ROLL_DEBUG").is_ok() { println!("rolled {:?}", rolled.iter().map(|f| *f as i32).collect::<Vec<_>>()); }
    let ok1 = n880 == 0 && n440 as f64 >= 0.9 * rolled.len() as f64 && level > 0.05;
    println!("{} roll 8: {n440}/{} windows at 440 Hz, {n880} at 880, rms {level:.3}", if ok1 { "ok  " } else { "FAIL" }, rolled.len());
    // let go at 2 s of audio: the UI's world at that time, the roll off
    let t_rel = out.len() as f64 / SR;
    world.advance(t_start + t_rel, &mut |_| {});
    world.clock.view = world.clock.sim_t;
    let mut d = world.cogs[ci].deck().unwrap();
    d.roll = 1.0;
    world.cogs[ci].set_deck(&d);
    a.message(&cogs::link::world_message(&world));
    let from = out.len();
    run(&mut a, &mut out, 2.0);
    // each window against the whole loop at the disc's place then (windows by an edge skipped)
    let (mut good, mut n) = (0, 0);
    for (i, c) in out[from + (0.1 * SR) as usize..].chunks(win).enumerate() {
        if c.len() < win { break }
        let t0 = t_rel + 0.1 + i as f64 * 0.02;
        let mut ph = Vec::new();
        for t in [t0, t0 + 0.02] { world.advance(t_start + t, &mut |_| {}); world.clock.view = world.clock.sim_t; ph.push(world.deck_phase(ci).unwrap()); }
        let f8 = |p: f64| ((p - p.floor()) * 8.).floor();
        if f8(ph[0]) != f8(ph[1]) { continue }
        let want = if f8(ph[0]) == 0. { 440. } else { 880. };
        n += 1;
        if near(hz(c), want) { good += 1 }
        if std::env::var("ROLL_DEBUG").is_ok() { println!("{t0:.2} ph {:.3} want {want} got {:.0}", ph[0] - ph[0].floor(), hz(c)); }
    }
    let ok2 = n > 50 && good as f64 >= 0.9 * n as f64;
    println!("{} roll let go: {good}/{n} windows as the whole loop at the disc's place", if ok2 { "ok  " } else { "FAIL" });
    ok1 && ok2
}
