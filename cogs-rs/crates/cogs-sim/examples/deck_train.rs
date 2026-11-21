//! A motor driving a deck, and a second deck dropped against the first: does the train still run?
use cogs_sim::{CogKind, World};
fn main() {
    let mut w = World::demo();
    let mut j = w.serialize();
    for k in ["cogs", "arms", "pads", "readers", "belts", "strings", "cams", "pits", "probes", "fields"] { j[k] = serde_json::json!([]); }
    w.reload(&j).unwrap();
    let m = w.add_cog(CogKind::Motor, 0., 0., 1.);
    let r = w.cogs[0].radius();
    let rd = radius48();
    let a = w.add_cog(CogKind::Disc, r + rd, 0., 1.);
    for dx in [0.0, -30.0, 30.0, -80.0] {
        let mut w2 = w.clone();
        let b = w2.add_cog(CogKind::Disc, r + 3. * rd + dx, 0., 1.);
        for id in [a, b] { w2.cog_mut(id).unwrap().track = Some(cogs_sim::deck_track()) }
        w2.solve();
        let s: Vec<String> = w2.cogs.iter().map(|c| format!("c{} ({:.0},{:.0}) L{} rpm {:.1}{}", c.id, c.x, c.y, c.layer, w2.rpm(w2.cog_ix(c.id).unwrap()), if c.jam { " JAM" } else { "" })).collect();
        println!("drop at +{dx}: {}", s.join(", "));
    }
    let _ = m;
}
fn radius48() -> f64 { cogs_sim::radius_n(48.0) }
