//! Deck knobs under automation, through the app's own audio path: an LFO locked to a cog and linked to a deck turns
//! one of its macros, the
//! deck sheet's routes carry the macro to its knobs, and the audio side moves them smoothly.
//!  - saves: a deck without routes saves as before (no new keys); one with them comes back the same
//!  - links: an LFO or probe links to a deck as to a synth (`add_macro_link`), on a free macro; its program targets the deck
//!  - level: a square LFO on M1, routed to the level, gates the deck (loud half a turn, quiet the other)
//!  - no zipper: a fast LFO routed to the level, or to the filter, leaves no steps in the output (the second
//!    difference stays at a pure sine's, where block steps of the same motion would show)
//!  - pitch: M1 routed to pitch +12 st (of a 72 st sweep: 1/6) at rest 1 plays an octave up
//!   cargo run -p cogs-app --release --example deck_mod_check
use cogs::link::{AudioSide, QUANTUM};
use cogs_dsp::Sample;
use cogs_sim::{MotionFrom, Part, PartRef, World};
use serde_json::{json, Value};
use std::f64::consts::TAU;

const SR: f64 = 48000.;
const SSR: f64 = 44100.;
fn hz(x: &[f32]) -> f64 { x.windows(2).filter(|p| (p[0] >= 0.) != (p[1] >= 0.)).count() as f64 / 2. / (x.len() as f64 / SR) }
fn rms(x: &[f32]) -> f64 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt() }
fn say(ok: bool, what: String) -> bool { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); ok }

fn play(world: &World, tone: &[f32], secs: f64) -> Vec<f32> {
    let mut a = AudioSide::new(SR as f32);
    a.sh.add_sample("tone", Sample { r: tone.to_vec(), l: tone.to_vec(), sr: SSR });
    a.message(&cogs::link::world_message(world));
    let mut out = Vec::new();
    for k in 0..(secs * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); out.extend_from_slice(&a.l[..QUANTUM]); }
    out
}
/// The largest second difference over the largest sample, in a stretch: a pure 440 Hz sine's is (2 sin(pi 440/fs))^2.
fn steps(x: &[f32]) -> f64 {
    let pk = x.iter().fold(0f32, |m, v| m.max(v.abs())) as f64;
    let d2 = x.windows(3).map(|w| (w[0] as f64 - 2. * w[1] as f64 + w[2] as f64).abs()).fold(0., f64::max);
    d2 / pk.max(1e-9)
}

/// The default world, every other voice quiet, disc `on` (the first reader's) a deck playing a 440 Hz tone at its own
/// speed, the readers on it gone.
fn deck_world() -> (World, u32, Vec<f32>) {
    let mut j: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    j["SPACE"]["wet"] = json!(0);
    for k in ["pads", "pits"] { j[k] = json!([]); }
    for r in j["readers"].as_array_mut().unwrap() { r["voice"] = json!({"kind":"kick","level":0}) }
    let probe = World::from_str(&j.to_string()).unwrap();
    let on = probe.readers[0].on.unwrap();
    let w = probe.cog(on).unwrap().w;
    let turn = TAU / w.abs();
    let mut world = World::from_str(&j.to_string()).unwrap();
    for id in world.readers.iter().filter(|r| r.on == Some(on)).map(|r| r.id).collect::<Vec<_>>() { world.remove(PartRef::Reader(id)) }
    let ci = world.cog_ix(on).unwrap();
    world.cogs[ci].track.as_mut().unwrap().dots.clear();
    let d = cogs_sim::Deck::from_json(&json!({"sample":"tone","start":0.5,"len":turn,"flip": w < 0.,"level":0.8}));
    world.cogs[ci].set_deck(&d);
    world.set_paused(false);
    world.solve();
    let tone: Vec<f32> = (0..(SSR * (turn + 2.)) as usize).map(|i| (0.5 * (i as f64 / SSR * 440. * TAU).sin()) as f32).collect();
    (world, on, tone)
}
fn edit_deck(w: &mut World, on: u32, f: impl FnOnce(&mut cogs_sim::Deck)) {
    let ci = w.cog_ix(on).unwrap();
    let mut d = w.cogs[ci].deck().unwrap();
    f(&mut d);
    w.cogs[ci].set_deck(&d);
}

fn main() {
    let mut ok = true;
    // ---------- saves ----------
    // (a synth voice has a "mods" key of its own: only the decks' records are looked at)
    let mut pw = World::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    // a fresh deck on its first disc
    if let Some(c) = pw.cogs.iter_mut().find(|c| c.track.is_some()) { c.track = Some(cogs_sim::deck_track()) }
    let plain = pw.serialize();
    let decks: Vec<&Value> = plain["cogs"].as_array().unwrap().iter().filter_map(|c| c.pointer("/track/deck")).collect();
    ok &= say(decks.len() == 1 && decks.iter().all(|d| d.get("mods").is_none() && d.get("mac").is_none()), format!("a fresh deck in the default world ({} deck) saves with no deck mod keys", decks.len()));
    let (mut w, on, tone) = deck_world();
    let before = w.cog(on).unwrap().deck().unwrap().to_json();
    ok &= say(before.get("mods").is_none() && before.get("mac").is_none(), format!("a deck without routes saves as before: {before}"));
    edit_deck(&mut w, on, |d| { d.mods.set(0, 0, -0.5); d.mods.set(2, 2, 0.25); d.mods.mac[3] = 0.4 });
    let back = World::from_str(&w.to_string()).unwrap();
    let (a, b) = (w.cog(on).unwrap().deck().unwrap(), back.cog(on).unwrap().deck().unwrap());
    ok &= say(a == b && b.mods.routes.len() == 2 && b.mods.mac[3] == 0.4, format!("routes and resting macros come back from the save: {}", back.cog(on).unwrap().deck().unwrap().to_json()["mods"]));
    edit_deck(&mut w, on, |d| d.mods = Default::default());

    // ---------- links ----------
    // (an LFO locked to another cog, one cycle a turn of it)
    let pc = w.cogs.iter().find(|x| x.id != on && x.w != 0.0 && x.track.is_none()).unwrap().clone();
    let cam = w.add_lfo(pc.x, pc.y + pc.radius() + 80.0);
    assert!(w.lock_lfo(cam, Some(pc.id)));
    let slot = w.add_macro_link(MotionFrom::Lfo(cam), Part::Deck(on));
    let mut got = Vec::new();
    w.motions(&mut |m| if m.from == MotionFrom::Lfo(cam) { got.push((m.target, m.slot)) });
    ok &= say(slot == Ok(1) && got == vec![(Part::Deck(on), 0)], format!("a locked LFO links to deck {on}: macro {slot:?}, programs {got:?}"));
    let probe = w.add_probe(pc.x + pc.radius() * 0.5, pc.y, 1.0).unwrap();
    let ps = w.add_macro_link(MotionFrom::Probe(probe), Part::Deck(on));
    let back = World::from_str(&w.to_string()).unwrap();
    let pr = back.probes.iter().find(|p| p.id == probe).unwrap();
    let cm = back.lfos.iter().find(|m| m.id == cam).unwrap();
    ok &= say(ps == Ok(2) && pr.to == Some(Part::Deck(on)) && cm.more.len() == 1 && cm.more[0].to == Part::Deck(on) && cm.lock == Some(pc.id),
        format!("a probe takes the next free macro ({ps:?}); both links come back from the save"));
    w.remove(PartRef::Probe(probe));
    // a deck gone: the links come loose
    let mut gone = w.clone();
    gone.remove(PartRef::Cog(on));
    ok &= say(gone.lfos.iter().filter(|m| m.id == cam).all(|m| m.more.is_empty()), "the deck removed, its links come loose".into());

    // ---------- level: a square LFO gates it ----------
    let ci = w.cog_ix(on).unwrap();
    let turn = TAU / w.cogs[ci].w.abs();
    if let Some(m) = w.lfos.iter_mut().find(|m| m.id == cam) { m.set_shape("square") }
    let steady = play(&w, &tone, 3.0);
    edit_deck(&mut w, on, |d| d.mods.set(0, 0, -0.8 / 1.5));
    let gated = play(&w, &tone, 3.0);
    let win = (0.02 * SR) as usize;
    let lv = |x: &[f32]| { let v: Vec<f64> = x[(0.5 * SR) as usize..].chunks(win).map(rms).collect(); (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0., f64::max)) };
    let (s0, s1) = lv(&steady);
    let (g0, g1) = lv(&gated);
    ok &= say(s1 - s0 < 0.02 && s1 > 0.1, format!("unrouted, the LFO leaves the level alone: rms {s0:.3} .. {s1:.3}"));
    ok &= say(g0 < 0.01 && g1 > 0.15, format!("M1 → level −53%: the square LFO gates it, rms {g0:.4} .. {g1:.3} (one turn {turn:.2} s)"));

    // ---------- no zipper: a fast LFO on the level, then on the filter ----------
    // locked to the fastest cog there is, a sine
    let fast = w.cogs.iter().filter(|x| x.id != on).max_by(|a, b| a.w.abs().total_cmp(&b.w.abs())).unwrap().clone();
    let fcam = w.add_lfo(fast.x, fast.y + fast.radius() + 80.0);
    assert!(w.lock_lfo(fcam, Some(fast.id)));
    w.remove(PartRef::Lfo(cam));
    // (M1 has a route now, so the link takes a free macro: routed afresh)
    let fs = (w.add_macro_link(MotionFrom::Lfo(fcam), Part::Deck(on)).unwrap() - 1) as u8;
    edit_deck(&mut w, on, |d| { d.mods.routes.clear(); d.mods.set(fs, 0, -0.8 / 1.5 * 0.5) });
    let rate = w.lfos.iter().find(|m| m.id == fcam).and_then(|m| w.lfo_cog(m)).map_or(0.0, |c| c.w.abs()) / TAU;
    let pure = (2. * (std::f64::consts::PI * 440. / SR).sin()).powi(2);
    let lvl = play(&w, &tone, 3.0);
    let s = &lvl[SR as usize..];
    // the same motion stepped once a block (what an unsmoothed knob would do), on the steady tone, as a yardstick
    let blk = cogs_dsp::BLOCK;
    let st = &steady[SR as usize..];
    let (lo, hi) = (st.iter().take(4800).fold(0f32, |m, v| m.max(v.abs())), 0.0f32);
    let _ = hi;
    let stepped: Vec<f32> = st.iter().enumerate().map(|(i, v)| { let t = (i / blk * blk) as f64 / SR; let g = 1. - 0.5 * (0.5 - 0.5 * (TAU * rate * t).cos()); v * g as f32 }).collect();
    let (z, zs) = (steps(s), steps(&stepped));
    let span = { let v: Vec<f64> = s.chunks(win).map(rms).collect(); (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0., f64::max)) };
    ok &= say(span.1 > 1.6 * span.0 && z < pure * 1.15, format!("M1 → level, LFO at {rate:.2} Hz: the level swings (rms {:.3} .. {:.3}); steps {:.5} against a pure sine's {pure:.5} (stepped once a block: {zs:.5}; peak {lo:.2})", span.0, span.1, z));
    edit_deck(&mut w, on, |d| { d.mods.routes.clear(); d.mods.set(fs, 2, -0.9); d.res = 0.3 });
    let flt = play(&w, &tone, 3.0);
    let s = &flt[SR as usize..];
    let span = { let v: Vec<f64> = s.chunks(win).map(rms).collect(); (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0., f64::max)) };
    let z = s.chunks(win).filter(|c| rms(c) > 0.01).map(steps).fold(0., f64::max);
    ok &= say(span.1 > 3.0 * span.0 && z < pure * 1.3, format!("M1 → filter −90%: the low-pass sweeps the tone (rms {:.4} .. {:.3}); steps {z:.5} against a pure sine's {pure:.5}", span.0, span.1));

    // ---------- pitch: an octave up, at rest ----------
    w.lfos.clear();
    edit_deck(&mut w, on, |d| { d.mods.routes.clear(); d.res = 0.0; d.mods.set(0, 1, 12.0 / 72.0); d.mods.mac[0] = 1.0 });
    let up = play(&w, &tone, 3.0);
    let f = hz(&up[SR as usize..]);
    ok &= say((f - 880.).abs() < 12., format!("M1 at rest 1 → pitch +12 st: {f:.1} Hz"));

    if !ok { std::process::exit(1) }
    println!("all ok");
}
