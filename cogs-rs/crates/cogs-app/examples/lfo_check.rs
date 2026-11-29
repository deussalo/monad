//! The LFO disc: a part that runs on the machine's clock and turns synth macros and deck knobs as probes do
//! (or, locked to a cog, one cycle a turn of it, as the cams it replaced did).
//!  - saves: a world without one saves as before (no `lfos` key); one with comes back the same, links and all
//!  - timing: a synced LFO's cycle is its division of the bar at the machine's bpm; a free one's is 1/rate
//!  - program: what it sends (the motion) reads the same as the disc shows, at any time; it lines up with the bar
//!  - paused: it holds still
//!  - shapes: every shape stays in 0 .. 1, the random ones the same each time for the same disc
//!  - links: it links to a deck on a free macro; removing the deck lets go; removing the link works
//!  - audio: a square LFO at 1/4 routed to a deck's level gates it twice a second at 120 bpm
//!   cargo run -p cogs-app --release --example lfo_check
use cogs::link::{AudioSide, QUANTUM};
use cogs_dsp::Sample;
use cogs_sim::lfo::*;
use cogs_sim::{MotionFrom, Part, PartRef, World};
use serde_json::{json, Value};
use std::f64::consts::TAU;

const SR: f64 = 48000.;
const SSR: f64 = 44100.;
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

/// The default world, every other voice quiet, the first reader's disc a deck playing a 440 Hz tone.
fn deck_world() -> (World, u32, Vec<f32>) {
    let mut j: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    j["SPACE"]["wet"] = json!(0);
    // (its own LFOs, and the old cam it has, which loads as one: the one added here is the only one)
    for k in ["pads", "pits", "cams", "lfos"] { j[k] = json!([]); }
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
    world.s.bpm = 120.0;
    world.s.beats = 4.0;
    world.set_paused(false);
    world.solve();
    let tone: Vec<f32> = (0..(SSR * (turn + 2.)) as usize).map(|i| (0.5 * (i as f64 / SSR * 440. * TAU).sin()) as f32).collect();
    (world, on, tone)
}

fn main() {
    let mut ok = true;
    // ---------- saves ----------
    let mut plain = World::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    plain.lfos.clear();
    ok &= say(plain.serialize().get("lfos").is_none(), "a world with no lfos saves with no lfos key".into());
    let (mut w, on, tone) = deck_world();
    let id = w.add_lfo(100.0, -50.0);
    {
        let l = w.lfos.iter_mut().find(|l| l.id == id).unwrap();
        l.set_shape("smooth");
        l.sync = "1/8T".into();
        l.rate = 3.5;
        l.phase = 0.25;
        l.lo = 0.1;
        l.hi = 0.9;
        l.r = 60.0;
    }
    let slot = w.add_macro_link(MotionFrom::Lfo(id), Part::Deck(on));
    let back = World::from_str(&w.to_string()).unwrap();
    let (a, b) = (lfo_out(w.lfos.iter().find(|l| l.id == id).unwrap()), back.lfos.iter().find(|l| l.id == id).map(lfo_out));
    ok &= say(Some(&a) == b.as_ref(), format!("an lfo comes back from the save: {a}"));
    ok &= say(slot == Ok(1) && back.lfos[0].more.len() == 1 && back.lfos[0].more[0].to == Part::Deck(on), format!("it links to deck {on} on macro {slot:?}, and the link is saved"));
    ok &= say(back.lfos[0].prof == w.lfos[0].prof, "a random shape's values come back the same (from the disc's id)".into());

    // ---------- timing ----------
    let mut l = w.lfos[0].clone();
    let mut per = Vec::new();
    for (sync, want) in [("1 bar", 2.0), ("4 bars", 8.0), ("1/4", 0.5), ("1/8", 0.25), ("1/8T", 1.0 / 6.0), ("1/4.", 0.75), ("1/16", 0.125)] {
        l.sync = sync.into();
        let p = w.lfo_period(&l);
        per.push(format!("{sync} {p:.4}s"));
        ok &= (p - want).abs() < 1e-9;
    }
    l.sync = "free".into();
    l.rate = 4.0;
    let pf = w.lfo_period(&l);
    ok &= say((pf - 0.25).abs() < 1e-12 && ok, format!("at 120 bpm in 4: {} · free at 4 Hz {pf:.3}s", per.join(", ")));
    let mut w90 = w.clone();
    w90.s.bpm = 90.0;
    l.sync = "1/4".into();
    ok &= say((w90.lfo_period(&l) - 60.0 / 90.0).abs() < 1e-12, format!("a quarter at 90 bpm: {:.4}s", w90.lfo_period(&l)));

    // ---------- program ----------
    // a sine on 1 bar from phase 0: at its low at each bar line, its high half way
    {
        let l = w.lfos.iter_mut().find(|l| l.id == id).unwrap();
        l.set_shape("sine");
        l.sync = "1 bar".into();
        l.phase = 0.0;
        l.lo = 0.0;
        l.hi = 1.0;
    }
    let mut worst: f64 = 0.0;
    let mut checks = 0;
    for &t in &[0.0, 0.37, 1.0, 1.5, 2.0, 3.21, 10.0, 17.75] {
        w.clock.sim_t = t;
        w.clock.view = t;
        let l = &w.lfos[0];
        let shown = l.lo + (l.hi - l.lo) * w.lfo_value(l);
        let mut sent = None;
        w.motions(&mut |m| if m.from == MotionFrom::Lfo(id) { sent = Some(m) });
        let m = sent.unwrap();
        // the program read now and a little later, against the disc then
        for dt in [0.0, 0.1, 0.77] {
            let at = l.lo + (l.hi - l.lo) * l.at(w.lfo_u(l, t + dt));
            worst = worst.max((m.value_at(t + dt) - at).abs());
            checks += 1;
        }
        worst = worst.max((m.value_at(t) - shown).abs());
    }
    ok &= say(worst < 1e-3, format!("the program reads as the disc shows: worst {worst:.2e} over {checks} times"));
    let l = w.lfos[0].clone();
    let (b0, b1, bh) = (l.at(w.lfo_u(&l, 4.0)), l.at(w.lfo_u(&l, 6.0)), l.at(w.lfo_u(&l, 7.0)));
    ok &= say(b0 < 1e-3 && b1 < 1e-3 && (bh - 1.0).abs() < 1e-3, format!("on the bar: {b0:.4} at bars 3 and 4 ({b1:.4}), {bh:.4} half way"));

    // ---------- paused ----------
    let mut p = w.clone();
    p.clock.view = 0.5;
    p.set_paused(true);
    p.clock.view = 0.5;
    let mut held = None;
    p.motions(&mut |m| if m.from == MotionFrom::Lfo(id) { held = Some((m.rate, m.value_at(0.0), m.value_at(100.0))) });
    let (r, v0, v1) = held.unwrap();
    ok &= say(r == 0.0 && v0 == v1 && (v0 - p.lfo_value(&p.lfos[0])).abs() < 1e-3, format!("paused, it holds at {v0:.3} (rate {r})"));

    // ---------- locked to a cog ----------
    // one cycle a turn of the cog, from where its wave is when locked; the program reads as the disc shows; saved
    // with it; free again (where it is) when unlocked or when its cog goes
    let mut k = w.clone();
    k.clock.view = k.clock.sim_t;
    let lc = k.cogs.iter().find(|c| c.w != 0.0 && c.id != on).unwrap().id;
    let val = |k: &World| k.lfo_value(k.lfos.iter().find(|l| l.id == id).unwrap());
    let v0 = val(&k);
    let locked = k.lock_lfo(id, Some(lc));
    let v1 = val(&k);
    ok &= say(locked && (v0 - v1).abs() < 1e-9, format!("locked to cog {lc}, it stays where it was: {v0:.4} → {v1:.4}"));
    let turn = TAU / k.cog(lc).unwrap().w.abs();
    let (mut worst, mut cyc) = (0.0f64, 0.0f64);
    let t0 = k.clock.sim_t;
    for i in 1..=12 {
        let t = t0 + i as f64 * 0.137;
        k.advance(t, &mut |_| {});
        k.clock.view = k.clock.sim_t;
        let l = k.lfos.iter().find(|l| l.id == id).unwrap();
        let shown = l.lo + (l.hi - l.lo) * k.lfo_value(l);
        let mut sent = None;
        k.motions(&mut |m| if m.from == MotionFrom::Lfo(id) { sent = Some(m) });
        let m = sent.unwrap();
        worst = worst.max((m.value_at(k.clock.sim_t) - shown).abs());
        for dt in [0.05, 0.3] {
            let at = l.lo + (l.hi - l.lo) * l.at(k.lfo_u(l, k.clock.sim_t + dt));
            worst = worst.max((m.value_at(k.clock.sim_t + dt) - at).abs());
        }
        let d = k.lfo_u(l, k.clock.sim_t + turn) - k.lfo_u(l, k.clock.sim_t);
        cyc = cyc.max((d - d.round()).abs());
    }
    ok &= say(worst < 1e-3 && cyc < 1e-9, format!("running, the program reads as the disc shows (worst {worst:.2e}); a turn of its cog ({turn:.2} s) is a cycle ({cyc:.1e})"));
    let back = World::from_str(&k.to_string()).unwrap();
    let bl = back.lfos.iter().find(|l| l.id == id).unwrap();
    ok &= say(bl.lock == Some(lc) && bl.lock_ix.is_some(), "the lock comes back from the save".into());
    let v2 = val(&k);
    k.lock_lfo(id, None);
    let v3 = val(&k);
    ok &= say(k.lfos.iter().any(|l| l.id == id && l.lock.is_none()) && (v2 - v3).abs() < 1e-9, format!("unlocked, it runs at its own rate from where it was: {v2:.4} → {v3:.4}"));
    k.lock_lfo(id, Some(lc));
    k.remove(PartRef::Cog(lc));
    ok &= say(k.lfos.iter().any(|l| l.id == id && l.lock_ix.is_none()), "its cog removed, it runs free".into());

    // ---------- shapes ----------
    let mut bad = Vec::new();
    for s in LFO_SHAPES {
        let t = lfo_table(s, 7);
        if t.len() != LFO_N || t.iter().any(|v| !(0.0..=1.0).contains(v)) { bad.push(s) }
    }
    let same = lfo_table("s&h", 7) == lfo_table("s&h", 7) && lfo_table("s&h", 7) != lfo_table("s&h", 8);
    ok &= say(bad.is_empty() && same, format!("all {} shapes stay in 0..1; s&h the same for a disc, another for another disc (bad: {bad:?})", LFO_SHAPES.len()));

    // ---------- links ----------
    let mut g = w.clone();
    g.remove_macro_link(MotionFrom::Lfo(id), 1);
    ok &= say(g.lfos[0].more.is_empty(), "the link taken away".into());
    let mut g = w.clone();
    g.remove(PartRef::Cog(on));
    ok &= say(g.lfos[0].more.is_empty(), "the deck removed, the link comes loose".into());
    let mut g = w.clone();
    g.remove(PartRef::Lfo(id));
    let mut any = false;
    g.motions(&mut |m| any |= matches!(m.from, MotionFrom::Lfo(_)));
    ok &= say(g.lfos.is_empty() && !any, "the lfo removed, nothing turns the deck".into());

    // ---------- audio: a square at 1/4 gates the deck ----------
    {
        let l = w.lfos.iter_mut().find(|l| l.id == id).unwrap();
        l.set_shape("square");
        l.sync = "1/4".into();
    }
    w.clock.sim_t = 0.0;
    w.clock.view = 0.0;
    let steady = play(&w, &tone, 3.0);
    let ci = w.cog_ix(on).unwrap();
    let mut d = w.cogs[ci].deck().unwrap();
    d.mods.set(0, 0, -0.8 / 1.5);
    w.cogs[ci].set_deck(&d);
    let gated = play(&w, &tone, 3.0);
    let win = (0.02 * SR) as usize;
    let lv = |x: &[f32]| x[(0.5 * SR) as usize..].chunks(win).map(rms).collect::<Vec<f64>>();
    let (s, gv) = (lv(&steady), lv(&gated));
    let (s0, s1) = (s.iter().cloned().fold(f64::MAX, f64::min), s.iter().cloned().fold(0., f64::max));
    let (g0, g1) = (gv.iter().cloned().fold(f64::MAX, f64::min), gv.iter().cloned().fold(0., f64::max));
    let loud: Vec<bool> = gv.iter().map(|v| *v > (g0 + g1) / 2.0).collect();
    let rises = loud.windows(2).filter(|p| !p[0] && p[1]).count();
    let frac = loud.iter().filter(|x| **x).count() as f64 / loud.len() as f64;
    ok &= say(s1 - s0 < 0.02 && s1 > 0.1, format!("unrouted, the lfo leaves the level alone: rms {s0:.3} .. {s1:.3}"));
    ok &= say(g0 < 0.01 && g1 > 0.15 && (4..=6).contains(&rises) && (frac - 0.5).abs() < 0.1,
        format!("M1 → level −53%: a square at 1/4 gates it, rms {g0:.4} .. {g1:.3}, {rises} rises in 2.5 s (2 a second), loud {:.0}% of the time", frac * 100.0));

    if !ok { std::process::exit(1) }
    println!("all ok");
}
