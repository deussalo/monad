//! The tooth grid's lock, on a deliberately off-grid world: turning it on puts every rotating part (cogs, the motor,
//! a disc, a deck) on the grid so every speed ratio in a train is straight or triplet; it is one step of undo; resizing
//! with the lock on snaps to the grid; a size that would overlap a neighbour gives way to the nearest that fits; a
//! cog no size fits is reported and left as it was; a jam stays a jam. Writes the world before and after to
//! /tmp/grid/ (off-grid.cogs.json, on-grid.cogs.json) for the snapshots.
//!   cargo run --release -p cogs-app --example grid_check
use cogs::stage::edits::world_key;
use cogs::stage::Stage;
use cogs_sim::{World, TAU};
use serde_json::json;

const R: f64 = 12.0 / TAU; // radius per tooth

fn cog(id: u32, x: f64, y: f64, n: f64) -> serde_json::Value {
    json!({"id":id,"x":x,"y":y,"n":n,"motor":null,"layer":0,"th":0,"th0":0,"tooth":0,"track":null})
}
fn off_grid() -> World {
    let r = |n: f64| n * R;
    let mut cogs = Vec::new();
    // train 1: a 24-tooth motor (on the grid) driving a 30, which drives a 50 disc below and a 40 deck to the right;
    // on the disc's axle a 14 (layer 1) drives a 10. On the motor's left a 20, with a loose 12 just 8 px beyond it
    let mut m = cog(1, 0.0, 0.0, 24.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    cogs.push(m);
    let gx = r(24.0) + r(30.0);
    cogs.push(cog(2, gx, 0.0, 30.0));
    let mut d = cog(3, gx, r(30.0) + r(50.0), 50.0);
    d["track"] = json!({"root":0,"octave":3,"range":1,"scale":"major","div":16,"dots":[]});
    cogs.push(d);
    let mut s = cog(4, gx, r(30.0) + r(50.0), 14.0);
    s["layer"] = json!(1);
    cogs.push(s);
    let mut t = cog(5, gx + r(14.0) + r(10.0), r(30.0) + r(50.0), 10.0);
    t["layer"] = json!(1);
    cogs.push(t);
    let hx = -(r(24.0) + r(20.0));
    cogs.push(cog(6, hx, 0.0, 20.0));
    cogs.push(cog(7, hx - r(20.0) - 8.0 - r(12.0), 0.0, 12.0));
    let mut e = cog(8, gx + r(30.0) + r(40.0), 0.0, 40.0);
    e["track"] = json!({"root":0,"octave":3,"range":1,"scale":"major","div":16,"dots":[],"deck":{"sample":"","start":0,"len":2}});
    cogs.push(e);
    // train 2: a motor driving a 24, A, in a ring of four meshes: A, a 10 above, a 24 (B) across, a 10 below. Resizing
    // either 10 against A drags B off the other 10: no grid size keeps the ring, so both are reported
    let mut m2 = cog(20, 0.0, 600.0, 24.0);
    m2["motor"] = json!({"rpm":30,"revs":1});
    cogs.push(m2);
    let ax = r(24.0) * 2.0;
    cogs.push(cog(21, ax, 600.0, 24.0));
    let dd = 2.0 * r(24.0) + 20.0;
    cogs.push(cog(22, ax + dd, 600.0, 24.0));
    let h = ((r(24.0) + r(10.0)).powi(2) - (dd / 2.0).powi(2)).sqrt();
    cogs.push(cog(23, ax + dd / 2.0, 600.0 - h, 10.0));
    cogs.push(cog(24, ax + dd / 2.0, 600.0 + h, 10.0));
    // a jam: a 20 and a 26 that overlap
    cogs.push(cog(30, 0.0, -500.0, 20.0));
    cogs.push(cog(31, 60.0, -500.0, 26.0));
    // a loose 21, free of the grid
    let mut f = cog(40, 400.0, -500.0, 21.0);
    f["free"] = json!(true);
    cogs.push(f);
    let j = json!({"S":{"bpm":120,"beats":4,"ratios":0},"cogs":cogs});
    let mut w = World::from_str(&j.to_string()).unwrap();
    w.solve();
    w
}

/// Whether x is 2^k, 3·2^k or 2^k/3.
fn musical(x: f64) -> bool {
    [1.0, 3.0, 1.0 / 3.0].iter().any(|f| {
        let l = (x / f).log2();
        (l - l.round()).abs() < 1e-9
    })
}

fn main() {
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| {
        println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" });
        ok &= pass
    };
    let _ = std::fs::create_dir_all("/tmp/grid");

    // --- 1. the lock quantises the world
    let mut w = off_grid();
    std::fs::write("/tmp/grid/off-grid.cogs.json", w.to_string()).unwrap();
    let before = world_key(&w);
    let off: Vec<(u32, f64)> = w.cogs.iter().filter(|c| !w.on_grid(c.n)).map(|c| (c.id, c.n)).collect();
    check("the world starts off the grid", off.len() >= 8, format!("{off:?}"));
    let jam0: Vec<u32> = w.cogs.iter().filter(|c| c.jam).map(|c| c.id).collect();
    let mut st = Stage::new();
    st.loaded(&w);
    let rep = st.set_grid(&mut w, true, 32.0).unwrap();
    println!("     report: {}", rep.text());
    for r in &rep.resized {
        println!("     cog {:>2}: {} -> {} teeth ({} a turn)", r.0, r.1, r.2, cogs_sim::note_text(w.turn_bars(w.cog_ix(r.0).unwrap())));
    }
    for m in &rep.moved {
        println!("     cog {:>2} moved {:.2} px", m.0, m.1);
    }
    let unplaced: Vec<u32> = rep.unplaced.iter().map(|u| u.0).collect();
    let still_off: Vec<(u32, f64)> = w.cogs.iter().filter(|c| !w.on_grid(c.n)).map(|c| (c.id, c.n)).collect();
    check("every rotating cog is on the grid, but those reported and the free one", still_off.iter().all(|c| unplaced.contains(&c.0) || c.0 == 40) && w.grid_on(),
        format!("off: {still_off:?}, reported {unplaced:?}"));
    check("the ring's two 10s are reported as unplaced, as they were", unplaced == vec![23, 24] && rep.unplaced.iter().all(|u| u.1 == 10.0),
        format!("{:?}", rep.unplaced));
    check("the report says so in words", rep.text().contains("OFF THE LADDER") && st.hint().map_or(false, |h| h.contains("cog 23")),
        format!("{:?}", st.hint()));
    check("  and the first is selected, so it is seen", st.sel == Some(cogs::stage::Sel::Cog(23)), format!("{:?}", st.sel));
    let deck = w.cog(8).unwrap();
    check("the deck and the disc are on the grid too", w.on_grid(deck.n) && w.on_grid(w.cog(3).unwrap().n) && deck.is_deck(),
        format!("deck {} disc {}", deck.n, w.cog(3).unwrap().n));
    // the train's speeds: every pair in a driven train (of grid sizes) at a straight or triplet ratio
    let mut pairs = 0;
    let mut bad = Vec::new();
    for (i, a) in w.cogs.iter().enumerate() {
        for (j, b) in w.cogs.iter().enumerate() {
            if j <= i || a.driver.is_none() || a.driver != b.driver || a.jam || b.jam || unplaced.contains(&a.id) || unplaced.contains(&b.id) {
                continue;
            }
            pairs += 1;
            let x = (w.rpm(i) / w.rpm(j)).abs();
            if !musical(x) {
                bad.push((a.id, b.id, x));
            }
        }
    }
    check("every rpm ratio in a train is straight or triplet", bad.is_empty() && pairs >= 20, format!("{pairs} pairs, off: {bad:?}"));
    let notes: Vec<String> = w.cogs.iter().enumerate().filter(|(_, c)| c.driver.is_some() && !c.jam).map(|(i, c)| format!("{}:{}", c.id, cogs_sim::note_text(w.turn_bars(i)))).collect();
    println!("     a turn of each, at 120 bpm: {}", notes.join(" "));
    // meshes held: every cog that meshed still meshes (the solver gives the train one speed from its motor)
    let driven: Vec<u32> = w.cogs.iter().filter(|c| c.driver.is_some()).map(|c| c.id).collect();
    check("every cog still turns with its train", [2, 3, 4, 5, 6, 8, 21, 22].iter().all(|i| driven.contains(i)), format!("driven {driven:?}"));
    let jam1: Vec<u32> = w.cogs.iter().filter(|c| c.jam).map(|c| c.id).collect();
    check("the jam still jams, and nothing else does", jam1 == jam0 && jam1 == vec![30, 31], format!("{jam0:?} -> {jam1:?}"));
    check("and its cogs are on the grid", w.on_grid(w.cog(30).unwrap().n) && w.on_grid(w.cog(31).unwrap().n), format!("{} {}", w.cog(30).unwrap().n, w.cog(31).unwrap().n));

    // --- 4. an overlap resolved: the 20 left of the motor would grow to 24 into the loose 12; it takes 16
    let h = rep.resized.iter().find(|r| r.0 == 6).copied();
    check("the 20 beside the loose 12 takes 16, the nearest size that fits", h == Some((6, 20.0, 16.0)), format!("{h:?}"));
    check("nothing overlaps that did not", w.overlaps() == 2, format!("{} overlapping", w.overlaps()));
    check("the moved cogs are reported", rep.moved.iter().any(|m| m.0 == 3) && rep.moved.iter().any(|m| m.0 == 8), format!("{:?}", rep.moved));
    std::fs::write("/tmp/grid/on-grid.cogs.json", w.to_string()).unwrap();
    let saved = World::from_str(&w.to_string()).unwrap();
    check("the lock and base are saved with the world", saved.grid_on() && saved.grid_base() == 32.0, format!("grid {} base {}", saved.s.grid, saved.s.grid_base));

    // --- 2. undo restores the old world, redo the locked one
    let after = world_key(&w);
    st.undo(&mut w);
    check("undo restores the off-grid world, lock off", world_key(&w) == before && !w.grid_on(), format!("said {:?}", st.edits.last_change));
    st.redo(&mut w);
    check("redo puts it back on the grid", world_key(&w) == after && w.grid_on(), String::new());

    // --- 3. resizing with the lock on snaps to the grid
    let ci = w.cog_ix(5).unwrap();
    let n0 = w.cogs[ci].n;
    let g = w.resizer(ci);
    let changed = w.set_teeth(&g, 15.0);
    check("a pull to 15 teeth lands on 16 (1/8T)", changed && w.cogs[ci].n == 16.0, format!("{n0} -> {} ({} a turn)", w.cogs[ci].n, cogs_sim::note_text(w.turn_bars(ci))));
    let mut seen = Vec::new();
    for raw in 6..=120 {
        let g = w.resizer(ci);
        w.set_teeth(&g, raw as f64);
        let n = w.cogs[ci].n;
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    check("every size a pull from 6 to 120 reaches is a grid size", seen.iter().all(|n| w.on_grid(*n)), format!("{seen:?}"));
    let di = w.cog_ix(3).unwrap();
    let g = w.resizer(di);
    w.set_teeth(&g, 7.0);
    check("a disc goes no smaller than 12 (1/16)", w.cogs[di].n >= 12.0 && w.on_grid(w.cogs[di].n), format!("{}", w.cogs[di].n));
    // off: as before
    let mut w2 = off_grid();
    let ci = w2.cog_ix(5).unwrap();
    let g = w2.resizer(ci);
    w2.set_teeth(&g, 15.0);
    check("with the lock off a resize is free, as before", w2.cogs[ci].n == 15.0, format!("{}", w2.cogs[ci].n));
    w2.s.ratios = 1.0;
    let g = w2.resizer(ci);
    w2.set_teeth(&g, 19.0);
    check("  and ratio snap uses the universal ladder (19 -> 16)", w2.cogs[ci].n == 16.0 && w2.on_grid(w2.cogs[ci].n), format!("{}", w2.cogs[ci].n));
    // --- 5. the base made finer, 1/32 -> 1/64: every size doubles (each keeps its musical value), the machine scales
    // with it so every mesh and axle holds, the speeds stay; one step of undo
    let mut w = off_grid();
    let mut st = Stage::new();
    st.loaded(&w);
    st.set_grid(&mut w, true, 32.0);
    let k32 = world_key(&w);
    let sizes: Vec<(u32, f64, String, f64)> = w.cogs.iter().enumerate().map(|(i, c)| (c.id, c.n, cogs_sim::note_text(w.size_bars(i)), w.rpm(i))).collect();
    let contacts = |w: &World| {
        let mut v = Vec::new();
        for i in 0..w.cogs.len() {
            for j in i + 1..w.cogs.len() {
                if let Some(c) = w.contact(i, j) {
                    v.push((w.cogs[i].id, w.cogs[j].id, format!("{c:?}")));
                }
            }
        }
        v
    };
    let c32 = contacts(&w);
    let rep = st.set_grid(&mut w, true, 64.0).unwrap();
    println!("     report: {}", rep.text());
    let doubled = sizes.iter().all(|(id, n, _, _)| w.cog(*id).map_or(false, |c| c.n == n * 2.0 || (rep.unplaced.iter().any(|u| u.0 == *id))));
    check("1/64: every cog's teeth doubled", doubled && rep.scale == 2.0,
        w.cogs.iter().map(|c| format!("{}:{}", c.id, c.n)).collect::<Vec<_>>().join(" "));
    let same_value = sizes.iter().all(|(id, _, v, _)| w.cog_ix(*id).map_or(false, |i| cogs_sim::note_text(w.size_bars(i)) == *v || rep.unplaced.iter().any(|u| u.0 == *id)));
    check("  each keeping its musical value", same_value && cogs_sim::note_text(w.size_bars(w.cog_ix(1).unwrap())) == "1/8",
        sizes.iter().map(|s| format!("{}:{}", s.0, s.2)).collect::<Vec<_>>().join(" "));
    check("  every mesh, axle and jam as it was", contacts(&w) == c32, format!("{} contacts", c32.len()));
    let same_speed = sizes.iter().all(|(id, _, _, r)| w.cog_ix(*id).map_or(false, |i| (w.rpm(i) - r).abs() < 1e-9));
    check("  every speed as it was", same_speed, String::new());
    check("  nothing overlaps that did not", w.overlaps() == 2, format!("{}", w.overlaps()));
    let id = w.add_cog(cogs_sim::CogKind::Disc, 2000.0, 2000.0, 1.0);
    check("  a new disc is a quarter: 96 teeth", w.cog(id).map(|c| c.n) == Some(96.0), format!("{:?}", w.cog(id).map(|c| c.n)));
    w.remove(cogs_sim::PartRef::Cog(id));
    st.undo(&mut w);
    check("  undo goes back to the 1/32 machine", world_key(&w) == k32 && w.grid_base() == 32.0, format!("said {:?}", st.edits.last_change));

    // --- 6. the size list made straight only: every held cog on 6 x 2^k, every speed ratio a power of two
    let mut w = off_grid();
    let mut st = Stage::new();
    st.loaded(&w);
    let rep = st.set_grid_with(&mut w, true, 32.0, 1.0).unwrap();
    println!("     report: {}", rep.text());
    let straight = w.cogs.iter().filter(|c| !c.free && !rep.unplaced.iter().any(|u| u.0 == c.id)).all(|c| [6.0, 12.0, 24.0, 48.0, 96.0, 192.0, 384.0].contains(&c.n));
    check("straight only: every held cog is base x 2^k", straight, w.cogs.iter().map(|c| format!("{}:{}", c.id, c.n)).collect::<Vec<_>>().join(" "));
    let mut bad = Vec::new();
    for (i, a) in w.cogs.iter().enumerate() {
        for (j, b) in w.cogs.iter().enumerate() {
            if j > i && a.driver.is_some() && a.driver == b.driver && !a.jam && !b.jam && !rep.unplaced.iter().any(|u| u.0 == a.id || u.0 == b.id) {
                let l = (w.rpm(i) / w.rpm(j)).abs().log2();
                if (l - l.round()).abs() > 1e-9 {
                    bad.push((a.id, b.id));
                }
            }
        }
    }
    check("  every rpm ratio in a train a power of two", bad.is_empty(), format!("{bad:?}"));
    check("  the free cog untouched", w.cog(40).map(|c| c.n) == Some(21.0), String::new());

    // --- 7. the free cog: untouched by the lock; held again, it snaps (one step of undo); its flag is saved
    let mut w = off_grid();
    let mut st = Stage::new();
    st.loaded(&w);
    let rep = st.set_grid(&mut w, true, 32.0).unwrap();
    check("the free 21 is left as it was", w.cog(40).map(|c| (c.n, c.free)) == Some((21.0, true)) && !rep.resized.iter().any(|r| r.0 == 40),
        format!("{:?}", w.cog(40).map(|c| c.n)));
    let saved = World::from_str(&w.to_string()).unwrap();
    check("  its freedom is saved with it", saved.cog(40).map_or(false, |c| c.free) && !saved.cog(2).unwrap().free, String::new());
    let fi = w.cog_ix(40).unwrap();
    let g = w.resizer(fi);
    w.set_teeth(&g, 23.0);
    check("  a free cog resizes to any size", w.cogs[fi].n == 23.0, format!("{}", w.cogs[fi].n));
    let g = w.resizer(fi);
    w.set_teeth(&g, 21.0);
    st.edits.commit(&w);
    let k_free = world_key(&w);
    let r2 = st.set_cog_free(&mut w, 40, false).unwrap();
    check("  held again, it snaps to its nearest size, 24", w.cog(40).map(|c| (c.n, c.free)) == Some((24.0, false)) && r2.resized == vec![(40, 21.0, 24.0)],
        format!("{:?} {:?}", r2, st.hint()));
    st.undo(&mut w);
    check("  and undo frees it at 21 again", world_key(&w) == k_free && w.cog(40).map(|c| (c.n, c.free)) == Some((21.0, true)), String::new());

    // --- 8. 2-bar ceiling scales cleanly across all three bases: 384t (1/32) -> 768t (1/64) -> 192t (1/16)
    let mut wb = World::from_str(&json!({
        "S": {"bpm": 120, "beats": 4, "grid": 1, "ratios": 1, "gridBase": 32},
        "cogs": [cog(1, 0.0, 0.0, 384.0)]
    }).to_string()).unwrap();
    wb.solve();
    let mut stb = Stage::new();
    stb.loaded(&wb);
    let n32 = (wb.cogs[0].n, cogs_sim::note_text(wb.size_bars(0)), wb.on_grid(wb.cogs[0].n));
    stb.set_grid(&mut wb, true, 64.0);
    let n64 = (wb.cogs[0].n, cogs_sim::note_text(wb.size_bars(0)), wb.on_grid(wb.cogs[0].n));
    stb.set_grid(&mut wb, true, 16.0);
    let n16 = (wb.cogs[0].n, cogs_sim::note_text(wb.size_bars(0)), wb.on_grid(wb.cogs[0].n));
    check("2-bar cog scales 384t (1/32) -> 768t (1/64) -> 192t (1/16) on the ladder",
        n32 == (384.0, "2 bars".into(), true) && n64 == (768.0, "2 bars".into(), true) && n16 == (192.0, "2 bars".into(), true),
        format!("1/32={n32:?}, 1/64={n64:?}, 1/16={n16:?}"));


    if ok { println!("grid check: all passed") } else { println!("grid check: FAILED"); std::process::exit(1) }
}
