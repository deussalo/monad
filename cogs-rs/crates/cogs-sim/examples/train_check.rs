//! Trains: one motor driving several discs, by mesh, by belt, on its axle, and discs driving discs.
//!   cargo run -p cogs-sim --example train_check
use cogs_sim::{CogKind, World};
fn show(w: &World, what: &str) {
    let s: Vec<String> = w.cogs.iter().map(|c| format!("c{}{} rpm {:.1}{}", c.id, if c.track.is_some() { "(disc)" } else if c.motor.is_some() { "(motor)" } else { "" }, w.rpm(w.cog_ix(c.id).unwrap()), if c.jam { " JAM" } else { "" })).collect();
    println!("{what}: {}", s.join(", "));
}
fn empty() -> World {
    let mut w = World::demo();
    let mut j = w.serialize();
    for k in ["cogs", "arms", "pads", "readers", "belts", "strings", "cams", "pits", "probes", "fields"] { j[k] = serde_json::json!([]); }
    w.reload(&j).unwrap();
    w
}
fn main() {
    // belts: one motor, two discs far apart
    let mut w = empty();
    let m = w.add_cog(CogKind::Motor, 0., 0., 1.);
    let a = w.add_cog(CogKind::Disc, 400., 0., 1.);
    let b = w.add_cog(CogKind::Disc, -400., 0., 1.);
    println!("belt 1: {:?}", w.add_belt(m, a, false));
    println!("belt 2: {:?}", w.add_belt(m, b, false));
    show(&w, "motor belted to two discs");
    let c = w.add_cog(CogKind::Disc, 0., 500., 1.);
    println!("belt disc-disc: {:?}", w.add_belt(a, c, false));
    show(&w, "+ disc belted to a disc");
    // mesh: discs dropped against the motor
    let mut w = empty();
    let m = w.add_cog(CogKind::Motor, 0., 0., 1.);
    let a = w.add_cog(CogKind::Disc, 150., 0., 1.);
    let b = w.add_cog(CogKind::Disc, -150., 0., 1.);
    let _ = (m, a, b);
    show(&w, "two discs dropped by the motor");
    for c in &w.cogs { println!("  c{} at ({:.0},{:.0}) r {:.1} layer {}", c.id, c.x, c.y, c.radius(), c.layer) }
    // axle: two discs on the motor's axle
    let mut w = empty();
    w.add_cog(CogKind::Motor, 0., 0., 1.);
    w.add_cog(CogKind::Disc, 0., 0., 1.);
    w.add_cog(CogKind::Disc, 0., 0., 1.);
    show(&w, "two discs on the motor's axle");
    // slip: two decks belted to one motor; a hand holds one still and scrubs the other backwards
    let mut w = empty();
    let m = w.add_cog(CogKind::Motor, 0., 0., 1.);
    let a = w.add_cog(CogKind::Disc, 400., 0., 1.);
    let b = w.add_cog(CogKind::Disc, -400., 0., 1.);
    for id in [a, b] { w.cog_mut(id).unwrap().track = Some(cogs_sim::deck_track()) }
    w.add_belt(m, a, false); w.add_belt(m, b, false);
    w.cog_mut(a).unwrap().scrub = Some(0.0);
    w.cog_mut(b).unwrap().scrub = Some(-20.0);
    w.solve();
    show(&w, "decks under two hands");
    let r = |id| w.rpm(w.cog_ix(id).unwrap());
    let ok = (r(m) - 30.).abs() < 1e-9 && r(a).abs() < 1e-9 && (r(b) + 20.).abs() < 1e-9;
    println!("{} slip: motor runs on, each deck as its hand has it", if ok { "ok  " } else { "FAIL" });
    if !ok { std::process::exit(1) }
}
