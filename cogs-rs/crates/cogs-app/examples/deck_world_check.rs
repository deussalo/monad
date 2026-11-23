//! A turntable in a world, through the app's own audio path: the default machine's disc made a deck disc playing a
//! 440 Hz sample, its loop as long as one turn of the disc takes, plays 440 Hz while the disc turns; paused, a vinyl
//! deck goes quiet. Then a loop roll: a sample at 440 Hz for the loop's first eighth and 880 Hz after; rolled by 8 only
//! 440 sounds, at the same rate; let go, the whole loop plays on where the disc is (slip).
//! And the styluses: a deck's own stylus plays it at the right pitch; a second plays the same loop offset by its angle;
//! a reader dropped onto a deck fires nothing and plays nothing; a save from before styluses, with a reader on the deck,
//! comes back with that reader as the deck's one stylus, and plays the same.
//!   cargo run -p cogs-app --release --example deck_world_check
use cogs::link::{AudioSide, QUANTUM};
use cogs_dsp::Sample;
use cogs_sim::{stylus_id, Part, PartRef, World};
use serde_json::{json, Value};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

const SR: f64 = 48000.;
const SSR: f64 = 44100.;
fn hz(x: &[f32]) -> f64 { x.windows(2).filter(|p| (p[0] >= 0.) != (p[1] >= 0.)).count() as f64 / 2. / (x.len() as f64 / SR) }
fn rms(x: &[f32]) -> f64 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() }
fn say(ok: bool, what: String) -> bool { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); ok }

/// `secs` of the world's audio through the app's audio path, with these samples loaded.
fn play(world: &World, samples: &[(&str, &Vec<f32>)], secs: f64) -> Vec<f32> {
    let mut a = AudioSide::new(SR as f32);
    for (name, l) in samples { a.sh.add_sample(name, Sample { r: (*l).clone(), l: (*l).clone(), sr: SSR }); }
    a.message(&cogs::link::world_message(world));
    let mut out = Vec::new();
    for k in 0..(secs * SR / QUANTUM as f64) as usize { a.block(k as f64 * QUANTUM as f64 / SR); a.clear_outbox(); out.extend_from_slice(&a.l[..QUANTUM]); }
    out
}
/// Where a reader segment crosses the circle of radius r about c (its angle), as an old save's stylus was taken.
fn crossing(c: (f64, f64), r: f64, s: [f64; 4]) -> Option<f64> {
    let (dx, dy, fx, fy) = (s[2] - s[0], s[3] - s[1], s[0] - c.0, s[1] - c.1);
    let (a, b) = (dx * dx + dy * dy, 2.0 * (fx * dx + fy * dy));
    let d = b * b - 4.0 * a * (fx * fx + fy * fy - r * r);
    if a == 0.0 || d < 0.0 { return None }
    [(-b - d.sqrt()) / (2.0 * a), (-b + d.sqrt()) / (2.0 * a)].into_iter().find(|u| (0.0..=1.0).contains(u)).map(|u| (fy + dy * u).atan2(fx + dx * u))
}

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
    let n_readers = probe.readers.len();
    // the readers on that disc: the first sounding, the others silenced (each a needle on the deck, silent)
    let n_on = probe.readers.iter().filter(|r| r.on == Some(on)).count();
    let seg = { let r = &probe.readers[0]; [r.x1, r.y1, r.x2, r.y2] };
    let (cx, cy, rad) = { let c = probe.cog(on).unwrap(); (c.x, c.y, c.radius()) };
    println!("disc {on} turns once in {turn:.3} s; reader {rid} on it");
    // a save from before styluses: the disc under the reader becomes a deck disc, the reader left on it
    j["readers"][0]["voice"]["level"] = json!(1);
    let deck0 = json!({"sample":"tone","start":0.5,"len":turn,"hold":false,"flip": w < 0.,"level":1});
    for c in j["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) {
        c["track"]["dots"] = json!([]);
        c["track"]["deck"] = deck0.clone();
    } }
    let tone: Vec<f32> = (0..(SSR * (turn + 2.)) as usize).map(|i| (0.5 * (i as f64 / SSR * 440. * TAU).sin()) as f32).collect();

    // ---------- an old save: its reader is the deck's one stylus now, and it plays as it did ----------
    let mut world = World::from_str(&j.to_string()).unwrap();
    world.set_paused(false);
    let ci = world.cog_ix(on).unwrap();
    let d = world.cogs[ci].deck().unwrap();
    // (a reader short of the groove: the angle of its middle)
    let want = crossing((cx, cy), rad * cogs_sim::deck::GROOVE, seg).unwrap_or(((seg[1] + seg[3]) / 2.0 - cy).atan2((seg[0] + seg[2]) / 2.0 - cx));
    let mut ok = say(d.styluses.len() == 1 && cogs_sim::deck::apart(d.styluses[0], want) < 1e-9,
        format!("old save: deck {on} has {} stylus(es) at {:.4} (the reader crossed its groove at {:.4})", d.styluses.len(), d.styluses[0], cogs_sim::wrap(want)));
    ok &= say(world.readers.len() == n_readers - n_on && !world.readers.iter().any(|r| r.on == Some(on)),
        format!("old save: reader {rid} and the {} silent ones on the deck are gone ({} readers of {n_readers})", n_on - 1, world.readers.len()));
    world.decks(&mut |m| println!("     deck {m:?}"));
    // saved again, it stays one stylus (a save with styluses is never migrated again)
    let again = World::from_str(&world.to_string()).unwrap();
    ok &= say(again.cogs[ci].deck().map(|d| d.styluses) == Some(d.styluses.clone()) && again.readers.len() == world.readers.len(),
        "old save: saved and loaded again, the same one stylus".into());
    let back = World::from_str(&cogs::link::world_message(&world)).ok();
    println!("     msg roundtrip ok: {}", back.is_some());
    let out = play(&world, &[("tone", &tone)], 3.0);
    let s = &out[(1.0 * SR) as usize..];
    let (f, level) = (hz(s), rms(s));
    ok &= say((f - 440.).abs() < 6. && level > 0.05, format!("old save turning: {f:.1} Hz, rms {level:.3}"));
    // the same deck saved with its stylus there, no reader: the same sound, sample for sample
    let mut jn = j.clone();
    jn["readers"].as_array_mut().unwrap().retain(|r| r["on"].as_u64() != Some(on as u64));
    for c in jn["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) { c["track"]["deck"]["styluses"] = json!([want]); } }
    let mut wn = World::from_str(&jn.to_string()).unwrap();
    wn.set_paused(false);
    let outn = play(&wn, &[("tone", &tone)], 3.0);
    let diff = out.iter().zip(&outn).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    ok &= say(diff < 1e-4 && out.len() == outn.len(), format!("old save plays the same as a deck saved with that stylus: largest difference {diff:.2e}"));

    // ---------- a new deck: its built-in stylus ----------
    ok &= builtin_check(&j, on, turn, &tone);
    // ---------- a second stylus: the same loop, a quarter turn on ----------
    ok &= second_check(&j, on, turn, w);
    // ---------- a reader dropped on a deck: it reads nothing, plays nothing ----------
    ok &= reader_check(&j, on, &tone);

    ok &= roll_check(&j, on, turn);
    if !ok { std::process::exit(1) }
    println!("all ok");
}

/// The default world with disc `on` a fresh deck (its own stylus, as a deck from the shelf has; the disc's pins kept,
/// so a reader that read it would fire) and the readers that were on it gone; the deck's record as `deck` says.
fn fresh_deck(j: &Value, on: u32, deck: &Value) -> World {
    // (the readers that were on it went as the old save loaded)
    let mut world = World::from_str(&j.to_string()).unwrap();
    for id in world.readers.iter().filter(|r| r.on == Some(on)).map(|r| r.id).collect::<Vec<_>>() { world.remove(PartRef::Reader(id)) }
    let ci = world.cog_ix(on).unwrap();
    let orig = World::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    let mut d = cogs_sim::Deck::from_json(deck);
    d.styluses = cogs_sim::Deck::default().styluses;
    world.cogs[ci].track.as_mut().unwrap().dots = orig.cog(on).unwrap().track.as_ref().unwrap().dots.clone();
    world.cogs[ci].set_deck(&d);
    world.set_paused(false);
    world.solve();
    world
}

fn builtin_check(j: &Value, on: u32, turn: f64, tone: &Vec<f32>) -> bool {
    let world = fresh_deck(j, on, &j["cogs"].as_array().unwrap().iter().find(|c| c["id"].as_u64() == Some(on as u64)).unwrap()["track"]["deck"]);
    let ci = world.cog_ix(on).unwrap();
    let d = world.cogs[ci].deck().unwrap();
    let mut ids = Vec::new();
    world.decks(&mut |m| ids.push(m.stylus));
    let mut ok = say(d.styluses == vec![cogs_sim::deck::STYLUS_A] && ids == vec![stylus_id(on, 0)],
        format!("built-in: a new deck has one stylus at {:.3}, playing as {:?}", d.styluses[0], ids));
    let out = play(&world, &[("tone", tone)], 3.0);
    let s = &out[(1.0 * SR) as usize..];
    let (f, level) = (hz(s), rms(s));
    ok &= say((f - 440.).abs() < 6. && level > 0.05, format!("built-in stylus turning: {f:.1} Hz, rms {level:.3} (one turn {turn:.3} s)"));
    ok
}

/// The loop swept 300 .. 900 Hz over one turn, so a place in it is its pitch. The stylus a quarter turn on hears what
/// the first heard a quarter turn earlier; both together are the two summed.
fn second_check(j: &Value, on: u32, turn: f64, w: f64) -> bool {
    let n = (SSR * (turn + 2.)) as usize;
    let mut ph = 0.0;
    let sweep: Vec<f32> = (0..n).map(|i| {
        let t = i as f64 / SSR;
        let u = ((t - 0.5) / turn).rem_euclid(1.0);
        ph += (300. + 600. * u) / SSR * TAU;
        (0.25 * ph.sin()) as f32
    }).collect();
    let deck = json!({"sample":"sweep","start":0.5,"len":turn,"hold":false,"flip": w < 0.,"level":0.5});
    let with = |s: Vec<f64>| { let mut wd = fresh_deck(j, on, &deck); let ci = wd.cog_ix(on).unwrap(); let mut d = wd.cogs[ci].deck().unwrap(); d.styluses = s; wd.cogs[ci].set_deck(&d); wd };
    let a0 = cogs_sim::deck::STYLUS_A;
    // the one the deck sheet's + adds: half a turn round (the quarters are where the cues and the speed knob sit)
    let mut dd = with(vec![a0]).cogs[0].deck().unwrap_or_default();
    dd.styluses = vec![a0];
    let added = dd.add_stylus().map(|k| dd.styluses[k]);
    let mut ok = say(added.map_or(false, |b| cogs_sim::deck::apart(b, a0 + PI) < 1e-9), format!("+ stylus adds one half a turn round: {added:?}"));
    let b0 = a0 + FRAC_PI_2;
    let (wa, wb, wab) = (with(vec![a0]), with(vec![b0]), with(vec![a0, b0]));
    let mut ids = Vec::new();
    wab.decks(&mut |m| ids.push((m.stylus, m.ph0)));
    let dph = (ids.get(0).map_or(0.0, |x| x.1) - ids.get(1).map_or(0.0, |x| x.1)).rem_euclid(1.0);
    ok &= say(ids.len() == 2 && ids[0].0 == stylus_id(on, 0) && ids[1].0 == stylus_id(on, 1) && ((dph - 0.25).abs() < 1e-9 || (dph - 0.75).abs() < 1e-9),
        format!("two styluses: ids {:?}, a quarter of the loop apart ({dph:.3})", ids.iter().map(|x| x.0).collect::<Vec<_>>()));
    let secs = 3.0;
    let (oa, ob, oab) = (play(&wa, &[("sweep", &sweep)], secs), play(&wb, &[("sweep", &sweep)], secs), play(&wab, &[("sweep", &sweep)], secs));
    // which way the second runs: the first's sound `lag` seconds before (a quarter turn behind) or after (ahead)
    let lag = if (dph - 0.25).abs() < 1e-6 { turn / 4.0 } else { -turn / 4.0 };
    let win = (0.02 * SR) as usize;
    let (mut good, mut n) = (0, 0);
    let mut t = 0.5;
    while t + 0.02 < secs {
        let (i, k) = ((t * SR) as usize, ((t - lag) * SR) as usize);
        t += 0.02;
        if t - 0.02 - lag < 0.3 || t - lag + 0.02 > secs { continue }
        let (fa, fb) = (hz(&oa[k..k + win]), hz(&ob[i..i + win]));
        // a window over the seam (the sweep's jump) counts neither
        if fa < 320. || fa > 880. { continue }
        n += 1;
        if (fa - fb).abs() < 25. { good += 1 }
    }
    ok &= say(n > 40 && good as f64 >= 0.9 * n as f64, format!("second stylus: {good}/{n} windows as the first a quarter turn ({:.3} s) {}", lag.abs(), if lag > 0.0 { "before" } else { "after" }));
    let from = (0.5 * SR) as usize;
    let res: Vec<f32> = (from..oab.len()).map(|i| oab[i] - oa[i] - ob[i]).collect();
    let (r0, r1) = (rms(&res), rms(&oab[from..]));
    ok &= say(r1 > 0.02 && r0 < 0.05 * r1, format!("both together: the two summed (rms {r1:.3}, left over {r0:.4})"));
    ok
}

fn reader_check(j: &Value, on: u32, tone: &Vec<f32>) -> bool {
    let deck = &j["cogs"].as_array().unwrap().iter().find(|c| c["id"].as_u64() == Some(on as u64)).unwrap()["track"]["deck"];
    let base = fresh_deck(j, on, deck);
    let mut world = base.clone();
    let ci = world.cog_ix(on).unwrap();
    let (cx, cy, rad) = (world.cogs[ci].x, world.cogs[ci].y, world.cogs[ci].radius());
    // dropped from the shelf onto the deck's groove, then told to seat there as a drag would
    let rid = world.add_reader(cx + rad * 0.62, cy, false);
    let ri = world.readers.iter().position(|r| r.id == rid).unwrap();
    world.seat(ri, Some(ci));
    // and lying across every ring of the record
    { let r = &mut world.readers[ri]; (r.x1, r.y1, r.x2, r.y2) = (cx + rad * 0.1, cy + 1.0, cx + rad * 0.98, cy + 1.0); r.voice.level = 1.0; }
    world.solve();
    let r = &world.readers[ri];
    let mut ok = say(r.on.is_none() && r.seat.is_none(), format!("reader {rid} dropped on deck {on}: not seated ({:?})", r.on));
    let mut ids = Vec::new();
    world.decks(&mut |m| ids.push(m.stylus));
    ok &= say(ids == vec![stylus_id(on, 0)], format!("  the deck plays from its own stylus only: {ids:?}"));
    // the deck turns under it for three seconds: nothing from it
    let mut fired = 0;
    let t0 = world.clock.sim_t;
    let mut wr = world.clone();
    wr.advance(t0 + 3.0, &mut |e| if e.part == Part::Reader(rid) || matches!(e.src, cogs_sim::Source::Dot { cog, .. } if cog == on) { fired += 1 });
    ok &= say(fired == 0, format!("  three seconds of the deck turning under it: {fired} notes"));
    // the same reader on the disc as a plain disc (its pins): it reads them, so the check means something
    let mut plain = world.clone();
    plain.cogs[ci].track.as_mut().unwrap().extra.remove("deck");
    plain.solve();
    let mut heard = 0;
    plain.advance(t0 + 3.0, &mut |e| if matches!(e.src, cogs_sim::Source::Dot { cog, .. } if cog == on) { heard += 1 });
    ok &= say(heard > 0, format!("  (the disc not a deck: the pins under it fire {heard} notes)"));
    // and the sound: the same as the deck without it
    let (o1, o0) = (play(&world, &[("tone", tone)], 2.0), play(&base, &[("tone", tone)], 2.0));
    let diff = o1.iter().zip(&o0).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    ok &= say(diff < 1e-4, format!("  it plays nothing: the deck sounds the same with it as without (largest difference {diff:.2e})"));
    ok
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
    let ci = world.cog_ix(on).unwrap();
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
