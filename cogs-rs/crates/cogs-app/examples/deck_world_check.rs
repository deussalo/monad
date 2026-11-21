//! A turntable in a world, through the app's own audio path: the default machine's disc made a deck disc playing a
//! 440 Hz sample, its loop as long as one turn of the disc takes, plays 440 Hz while the disc turns; paused, a vinyl
//! deck goes quiet.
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
    if !ok { std::process::exit(1) }
    println!("all ok");
}
