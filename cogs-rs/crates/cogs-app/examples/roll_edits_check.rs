//! The roll's edits and recording, driven as a finger and a keyboard would: a box dragged to the strip's edge scrolls
//! it and takes the notes it reaches; quantize moves selected starts to the snap; record lands notes as played unless
//! record quantize is on; a replacing take clears the pins the reader passes and keeps its own.
//!   cargo run -p cogs-app --example roll_edits_check
use cogs::rec::{Rec, RecOpts};
use cogs::stage::roll::Roll;
use cogs::stage::Sel;
use cogs_sim::{Dot, World};
use std::f64::consts::TAU;

fn world() -> World {
    let mut w = World::from_str(include_str!("../../../../cogs/src/default-world.json")).unwrap();
    w.set_paused(false);
    let t0 = w.clock.sim_t;
    w.advance(t0 + 0.05, &mut |_| {});
    w
}
fn cols(w: &World, id: u32) -> Vec<f64> {
    let c = w.cog(id).unwrap();
    let t = c.track.as_ref().unwrap();
    let dir = if c.w < 0. { -1. } else { 1. };
    t.dots.iter().map(|d| ((-dir * d.a).rem_euclid(TAU) / TAU * t.div * 1e4).round() / 1e4).collect()
}

fn main() {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| { println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" }); ok &= pass };

    // --- a box dragged to the right edge scrolls the strip and takes notes beyond the first view
    let mut w = world();
    let id = w.cogs.iter().find(|c| c.track.is_some()).unwrap().id;
    let mut r = Roll::new(id);
    r.zx = 3.0; // wide steps, so the disc runs past the box
    let g = r.geo(&w, 400.0, 600.0).unwrap();
    let mut out = Vec::new();
    let (mut now, y) = (10.0, 10.0);
    let x0 = 60.0; // the top row, emptied below, so the press holds into a box
    {
        let t = w.cog_mut(id).unwrap().track.as_mut().unwrap();
        let top = (t.rings() - 1) as f64;
        t.dots.retain(|d| d.ring != top);
    }
    r.touch_down(&mut w, &mut out, &g, 1, (x0, y), now);
    for _ in 0..30 { now += 1. / 60.; r.tick(&mut w, Some(&g), now, &mut out); }
    let edge = g.rect.width() as f64 - 4.0;
    r.touch_move(&mut w, &mut out, &g, 1, (edge, y + 2.0 * g.row), now);
    let sx0 = r.sx;
    for _ in 0..60 { now += 1. / 60.; r.tick(&mut w, Some(&g), now, &mut out); }
    let scrolled = r.sx - sx0;
    r.touch_up(&mut w, &mut out, &g, 1, false, now);
    let view_cols = (g.rect.width() as f64 - 34.0) / g.cw;
    let far = r.sel.iter().filter(|&&i| {
        let c = w.cog(id).unwrap(); let d = &c.track.as_ref().unwrap().dots[i];
        let dir = if c.w < 0. { -1. } else { 1. }; (-dir * d.a).rem_euclid(TAU) / TAU * c.track.as_ref().unwrap().div > view_cols
    }).count();
    check("box at the edge scrolls", scrolled > 50.0, format!("scrolled {scrolled:.0} px in 1 s"));
    check("box takes notes it scrolled to", far > 0, format!("{} selected, {far} past the first view", r.sel.len()));

    // --- quantize the selection to the snap
    let mut w = world();
    let mut r = Roll::new(id);
    {
        let c = w.cog_mut(id).unwrap();
        let dir = if c.w < 0. { -1. } else { 1. };
        let t = c.track.as_mut().unwrap();
        t.dots.clear();
        for x in [1.3f64, 4.6, 7.49] { t.dots.push(Dot::new(0.0, (-dir * x * TAU / t.div).rem_euclid(TAU))); }
    }
    r.sel = vec![0, 1, 2];
    r.snap = 5; // step
    let moved = r.quantize_sel(&mut w);
    let c = cols(&w, id);
    check("quantize to step", moved && c == vec![1.0, 5.0, 7.0], format!("{c:?}"));

    // --- record: as played by default, on the grid with record quantize
    for (quant, want_grid) in [(0usize, false), (5, true)] {
        let mut w = world();
        { let t = w.cog_mut(id).unwrap().track.as_mut().unwrap(); t.dots.clear(); }
        let (mut rec, _) = Rec::start(&mut w, Some(Sel::Cog(id)), true, RecOpts { replace: false, quant }).unwrap();
        let mut grid = true;
        for k in 0..6 {
            let t0 = w.clock.sim_t;
            w.advance(t0 + 0.137, &mut |_| {});
            let at = w.clock.sim_t;
            rec.note_on(&mut w, 57 + 2 * (k % 3), 100, at, 1.0);
            let t0 = w.clock.sim_t;
            w.advance(t0 + 0.05, &mut |_| {});
            let at = w.clock.sim_t;
            rec.note_off(&mut w, 57 + 2 * (k % 3), at);
        }
        let _ = rec.stop(&mut w, 0.0);
        let c = cols(&w, id);
        for x in &c { if (x - x.round()).abs() > 1e-3 { grid = false } }
        check(if quant == 0 { "record default: as played" } else { "record quantize: on the step" }, grid == want_grid && !c.is_empty(), format!("{c:?}"));
    }

    // --- replace: a take with no notes over a whole turn clears the reader's rings; add keeps them
    for replace in [false, true] {
        let mut w = world();
        let n0 = w.cog(id).unwrap().track.as_ref().unwrap().dots.len();
        // the rings the reader crosses: only those are its to rewrite
        let (c, rd) = (w.cog(id).unwrap().clone(), w.readers.iter().find(|r| r.on == Some(id)).unwrap().clone());
        let reach = |ring: f64| { let r = c.ring_r(ring); let (d1, d2) = ((rd.x1 - c.x).hypot(rd.y1 - c.y), (rd.x2 - c.x).hypot(rd.y2 - c.y)); d1.min(d2) <= r && r <= d1.max(d2) };
        let out_of_reach = c.track.as_ref().unwrap().dots.iter().filter(|d| !reach(d.ring)).count();
        let (mut rec, _) = Rec::start(&mut w, Some(Sel::Cog(id)), true, RecOpts { replace, quant: 0 }).unwrap();
        let rev = TAU / w.cog(id).unwrap().w.abs();
        let mut played = false;
        let steps = (rev * 1.1 / (1. / 60.)) as usize;
        for k in 0..steps {
            let t0 = w.clock.sim_t;
            w.advance(t0 + 1. / 60., &mut |_| {});
            let at = w.clock.sim_t;
            if k == steps / 2 { rec.note_on(&mut w, 60, 100, at, 1.0); played = true; }
            if k == steps / 2 + 5 { rec.note_off(&mut w, 60, at); }
            rec.sweep(&mut w, at);
        }
        let erased = rec.erased;
        let _ = rec.stop(&mut w, 0.0);
        let n1 = w.cog(id).unwrap().track.as_ref().unwrap().dots.len();
        if replace { check("replace: one turn rewrites what the reader plays", played && n1 == out_of_reach + 1 && erased as usize == n0 - out_of_reach, format!("{n0} pins before ({out_of_reach} out of its reach), {n1} after, {erased} replaced")); }
        else { check("add: the take adds to the plate", n1 >= n0 && erased == 0, format!("{n0} pins before, {n1} after")); }
    }
    if !ok { std::process::exit(1) }
    println!("all ok");
}
