//! An empty machine is silent: no parts, nothing heard, through the app's own audio path.
//!   cargo run -p cogs-app --release --example silence_check
use cogs::link::{AudioSide, QUANTUM};
use cogs_sim::World;
use serde_json::{json, Value};
const SR: f64 = 48000.;
fn main() {
    let mut j: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    for k in ["cogs", "arms", "pads", "readers", "belts", "strings", "cams", "pits", "probes", "fields"] { j[k] = json!([]); }
    let w = World::from_str(&j.to_string()).unwrap();
    let mut a = AudioSide::new(SR as f32);
    // first the default machine playing for a while, as a session would be, then every part taken away
    if std::env::args().any(|x| x == "after") {
        let mut fj: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
        if std::env::args().any(|x| x == "dry") { fj["SPACE"]["wet"] = json!(0); j["SPACE"]["wet"] = json!(0); }
        let w = World::from_str(&j.to_string()).unwrap();
        let mut full = World::from_str(&fj.to_string()).unwrap();
        full.set_paused(false);
        a.message(&cogs::link::world_message(&full));
        let mut pk = 0f32;
        for k in 0..(8.0 * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); for x in &a.l[..QUANTUM] { pk = pk.max(x.abs()) } }
        println!("playing: peak {pk:.3}");
    }
    a.message(&cogs::link::world_message(&w));
    let mut out = Vec::new();
    for k in 0..(30.0 * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); out.extend_from_slice(&a.l[..QUANTUM]); }
    for sec in (0..30).step_by(3) {
        let s = &out[sec * SR as usize..(sec + 1) * SR as usize];
        let rms = (s.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        let peak = s.iter().fold(0f32, |m, x| m.max(x.abs()));
        let zc = s.windows(2).filter(|p| (p[0] >= 0.) != (p[1] >= 0.)).count();
        let nan = s.iter().any(|x| !x.is_finite());
        println!("second {sec}: rms {rms:.2e} peak {peak:.2e} ~{} Hz nan {nan}", zc / 2);
    }
}
