//! Proof suite for universal-ladder ratio snapping and global ratio snap:
//! 1. Reproduces every old stuck-at-2x failure mode (anchor integer-filter ceiling, 2x/4x anchor cap,
//!    overlap freeze on fast pull, overlap freeze on narrow obstacle, loose-cog drift) and proves each is fixed.
//! 2. Pull from smallest to largest reaches every ladder size (all 3 size sets, all 3 base units, cogs & discs)
//!    with per-resize ratio snap ON, keeping meshes and pairwise proportionality well beyond 2x (up to 32x / 64x).
//! 3. Blocked resize names the blocking cog in ResizeResult and in the Stage hint strip.
//! 4. Global ratio snap ON puts every rotating part on the ladder; coherent toggles + undo/redo work cleanly.
//! 5. Old saves load untouched until resized or global lock is turned on.
//!   cargo run -p cogs-app --example ratio_check
use cogs::stage::edits::world_key;
use cogs::stage::Stage;
use cogs_sim::{ResizeResult, World, TAU};
use serde_json::json;

const R: f64 = 12.0 / TAU;

fn cog(id: u32, x: f64, y: f64, n: f64) -> serde_json::Value {
    json!({"id":id,"x":x,"y":y,"n":n,"motor":null,"layer":0,"th":0,"th0":0,"tooth":0,"track":null})
}

fn world_of(cogs: Vec<serde_json::Value>, ratios: f64, grid: f64) -> World {
    let j = json!({"S":{"bpm":120,"beats":4,"ratios":ratios,"grid":grid},"cogs":cogs});
    let mut w = World::from_str(&j.to_string()).unwrap();
    w.solve();
    w
}

/// What the old relative-to-anchor SNAP_RATIOS logic allowed for anchor `an` (proving the bug we replaced).
fn old_snap_sizes(an: f64, min: f64) -> Vec<f64> {
    const OLD: [f64; 11] = [1.0 / 4.0, 1.0 / 3.0, 1.0 / 2.0, 2.0 / 3.0, 3.0 / 4.0, 1.0, 4.0 / 3.0, 3.0 / 2.0, 2.0, 3.0, 4.0];
    OLD.iter().map(|r| an * r).filter(|m| *m == m.trunc() && *m >= min && *m <= 240.0).collect()
}

fn pull_sweep(w: &mut World, ci: usize, from: usize, to: usize) -> Vec<f64> {
    let mut seen = Vec::new();
    for raw in from..=to {
        let g = w.resizer(ci);
        w.set_teeth(&g, raw as f64);
        let n = w.cogs[ci].n;
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    seen
}

fn main() {
    let r = |n: f64| n * R;
    let mut ok = true;
    let mut check = |name: &str, pass: bool, info: String| {
        println!("{} {name}: {info}", if pass { "ok  " } else { "FAIL" });
        ok &= pass;
    };

    // --- 1. Old stuck-at-2x bug #1: anchor=85t (capstan cog 4)
    let old_85 = old_snap_sizes(85.0, 6.0);
    check("old bug reproduced: anchor=85t locked to [85, 170] (1x..2x only)", old_85 == vec![85.0, 170.0], format!("{old_85:?}"));
    let mut m = cog(1, 0.0, 0.0, 85.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    let mut w = world_of(vec![m, cog(2, r(85.0) + r(85.0), 0.0, 85.0)], 1.0, 0.0);
    let seen_85 = pull_sweep(&mut w, 1, 6, 420);
    let expected_32 = vec![6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0];
    check("fixed: anchor=85t reaches full 2-bar universal ladder 6..=384", seen_85 == expected_32, format!("{seen_85:?}"));

    // --- 2. Old stuck-at-2x/4x bug #2: anchor=12t (default new motor) & anchor=96t (half-bar disc)
    let old_12 = old_snap_sizes(12.0, 6.0);
    check("old bug reproduced: anchor=12t capped at 48t (4x) and mixed 9/18/36 with 8/16", old_12.last() == Some(&48.0), format!("{old_12:?}"));
    let old_96 = old_snap_sizes(96.0, 6.0);
    check("old bug reproduced: anchor=96t capped at 192t (2x max)", old_96.last() == Some(&192.0) && old_96.first() == Some(&24.0), format!("{old_96:?}"));
    let mut m = cog(1, 0.0, 0.0, 12.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    let mut w = world_of(vec![m, cog(2, r(12.0) + r(24.0), 0.0, 24.0)], 1.0, 0.0);
    let seen_12 = pull_sweep(&mut w, 1, 6, 420);
    check("fixed: anchor=12t reaches every ladder size 6..=384 (up to 32x motor, 64x span)", seen_12 == expected_32, format!("{seen_12:?}"));
    // verify mesh still holds after sweeping from 6 to 384
    check("  and keeps its mesh with the anchor throughout", w.contact(0, 1) == Some(cogs_sim::Contact::Mesh) && w.cogs[1].driver == Some(0),
        format!("contact={:?}, rpm={:.2}", w.contact(0, 1), w.rpm(1)));

    // --- 3. Old stuck-at-2x bug #3: default-world disc 2 (48t = 2x of 24t motor) fast pull past wall + blocked hint
    let def_json = std::fs::read_to_string("../cogs/src/default-world.json").unwrap();
    let mut wd = World::from_str(&def_json).unwrap();
    wd.s.ratios = 1.0;
    wd.solve();
    let d2 = wd.cog_ix(2).unwrap();
    // Keep one Resizer across the gesture (as Gesture::Rim does from the press at 48t)
    let g = wd.resizer(d2);
    let res1 = wd.set_teeth_info(&g, 110.0);
    check("fixed: fast pull past obstacle on default-world disc 2 advances 48 -> 64 instead of freezing at 2x",
        res1 == ResizeResult::Changed(64.0) && wd.cogs[d2].n == 64.0, format!("{res1:?}, n={}", wd.cogs[d2].n));
    // Pulling further along the same drag toward 96 is blocked by disc 8 (or disc 10) and names it!
    let res2 = wd.set_teeth_info(&g, 96.0);
    let blocked_by_neighbour = matches!(res2, ResizeResult::Blocked { wanted: 96.0, by: Some(id) } if id == 8 || id == 10);
    check("fixed: pulling into wall reports Blocked with blocking disc id", blocked_by_neighbour && wd.cogs[d2].n == 64.0,
        format!("{res2:?}, n={}", wd.cogs[d2].n));
    // Verify Stage hint strip surfaces the blocker during an actual rim drag from 48t!
    let mut wd2 = World::from_str(&def_json).unwrap();
    wd2.s.ratios = 1.0;
    wd2.s.zoom = 1.0;
    wd2.view.x = 0.0;
    wd2.view.y = 137.5;
    wd2.solve();
    let d2 = wd2.cog_ix(2).unwrap();
    let c2 = wd2.cogs[d2].clone();
    let r2 = c2.radius();
    let mut st = Stage::new();
    st.loaded(&wd2);
    let ctx = egui::Context::default();
    let mut io = cogs::stage::StageIo::default();
    let mut time = 0.0;
    let mut run_ev = |events: Vec<egui::Event>, st: &mut Stage, w: &mut World| {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 900.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        time += 0.05;
        let mut full = ctx.run_ui(raw, |ui| {
            let _ = st.show(ui, w, &io);
        });
        full.textures_delta.clear();
        io.heard += 0.05;
    };
    // First frame to establish rect (600x900)
    run_ev(vec![], &mut st, &mut wd2);
    let to_scr = |wx: f64, wy: f64| -> egui::Pos2 {
        egui::pos2((300.0 + (wx - wd2.view.x) * wd2.s.zoom) as f32, (450.0 + (wy - wd2.view.y) * wd2.s.zoom) as f32)
    };
    let rim_pt = to_scr(c2.x, c2.y + r2);
    let mid_pt = to_scr(c2.x, c2.y + r2 + 65.0);  // advances 48 -> 64
    let wall_pt = to_scr(c2.x, c2.y + r2 + 160.0); // hits disc 8/10 wall at 96+
    run_ev(vec![egui::Event::PointerMoved(rim_pt), egui::Event::PointerButton { pos: rim_pt, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }], &mut st, &mut wd2);
    run_ev(vec![egui::Event::PointerMoved(mid_pt)], &mut st, &mut wd2);
    run_ev(vec![egui::Event::PointerMoved(wall_pt)], &mut st, &mut wd2);
    let hint_during_block = st.hint().map(|s| s.to_string());
    run_ev(vec![egui::Event::PointerButton { pos: wall_pt, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }], &mut st, &mut wd2);
    check("stage hint strip explains what blocks the resize",
        wd2.cogs[d2].n == 64.0 && hint_during_block.as_deref().map_or(false, |h| h.contains("blocked by disc 8") || h.contains("blocked by disc 10")),
        format!("n={}, hint={hint_during_block:?}", wd2.cogs[d2].n));

    // --- 4. Old stuck-at-2x bug #4: narrow obstacle in drag direction (layer-1 rider on cog 2's axle collides with
    //        layer-1 bystander cog 4 when cog 2 = 96t, but clears at 48t and 192t)
    let mut m = cog(1, 0.0, 0.0, 24.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    let x2 = r(24.0) + r(48.0);
    let mut rider = cog(3, x2, 0.0, 12.0);
    rider["layer"] = json!(1);
    let mut bystander = cog(4, r(24.0) + r(96.0), 20.0, 12.0);
    bystander["layer"] = json!(1);
    let mut w = world_of(vec![m, cog(2, x2, 0.0, 48.0), rider, bystander], 1.0, 0.0);
    let g = w.resizer(1);
    let res = w.set_teeth_info(&g, 96.0);
    check("fixed: narrow obstacle at 96t jumps to next clear ladder size 192t instead of freezing at 48t (2x)",
        res == ResizeResult::Changed(192.0) && w.cogs[1].n == 192.0 && w.overlaps() == 0,
        format!("{res:?}, n={}, overlaps={}", w.cogs[1].n, w.overlaps()));

    // --- 5. Old bug #5: loose cog (no anchor) with ratio snap ON now snaps to universal ladder
    let mut w = world_of(vec![cog(1, 0.0, 0.0, 24.0)], 1.0, 0.0);
    let g = w.resizer(0);
    w.set_teeth(&g, 37.0);
    check("fixed: loose cog with ratio snap ON snaps to ladder (37 -> 32)", w.cogs[0].n == 32.0 && w.on_grid(w.cogs[0].n), format!("{}", w.cogs[0].n));

    // --- 6. Pull from smallest to largest up to 2 bars across ALL 3 bases and ALL 3 size sets (ratio snap ON, global OFF)
    let ladder_cases: &[(f64, usize, &[f64])] = &[
        (16.0, 0, &[6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0]),
        (16.0, 1, &[6.0, 12.0, 24.0, 48.0, 96.0, 192.0]),
        (16.0, 2, &[6.0, 9.0, 12.0, 18.0, 24.0, 36.0, 48.0, 72.0, 96.0, 144.0, 192.0]),
        (32.0, 0, &[6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0]),
        (32.0, 1, &[6.0, 12.0, 24.0, 48.0, 96.0, 192.0, 384.0]),
        (32.0, 2, &[6.0, 9.0, 12.0, 18.0, 24.0, 36.0, 48.0, 72.0, 96.0, 144.0, 192.0, 288.0, 384.0]),
        (64.0, 0, &[6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0, 512.0, 768.0]),
        (64.0, 1, &[6.0, 12.0, 24.0, 48.0, 96.0, 192.0, 384.0, 768.0]),
        (64.0, 2, &[6.0, 9.0, 12.0, 18.0, 24.0, 36.0, 48.0, 72.0, 96.0, 144.0, 192.0, 288.0, 384.0, 576.0, 768.0]),
    ];
    for &(base, set_i, expected) in ladder_cases {
        let mut m = cog(1, 0.0, 0.0, 24.0);
        m["motor"] = json!({"rpm":30,"revs":1});
        let mut w = world_of(vec![m, cog(2, r(24.0) + r(12.0), 0.0, 12.0)], 1.0, 0.0);
        w.s.grid_base = base;
        w.s.grid_set = set_i as f64;
        let top = (2.0 * 6.0 * base) as usize + 64;
        let seen = pull_sweep(&mut w, 1, 6, top);
        check(&format!("base 1/{} set {set_i} ({}): sweeps every rung up to 2 bars ({})", base as u32, cogs_sim::grid::GRID_SETS[set_i], expected.last().unwrap()),
            seen == expected && cogs_sim::note_text(w.size_bars(1)) == "2 bars",
            format!("{seen:?}, note={}", cogs_sim::note_text(w.size_bars(1))));
    }
    // Disc minimum (12) up to 2 bars at 1/64 (768 teeth = 64x span!)
    let mut m = cog(1, 0.0, 0.0, 24.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    let mut d = cog(2, r(24.0) + r(48.0), 0.0, 48.0);
    d["track"] = json!({"root":0,"octave":3,"range":1,"scale":"major","div":16,"dots":[]});
    let mut w = world_of(vec![m, d], 1.0, 0.0);
    w.s.grid_base = 64.0;
    let seen_disc64 = pull_sweep(&mut w, 1, 6, 820);
    let expected_disc64 = vec![12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0, 512.0, 768.0];
    check("disc at 1/64 base with ratio snap ON sweeps 12..=768 (64x span)", seen_disc64 == expected_disc64, format!("{seen_disc64:?}"));

    // --- 6b. Free cogs and ratio-snap-off cogs stay clamped at MAX_TEETH (240)
    let mut m = cog(1, 0.0, 0.0, 24.0);
    m["motor"] = json!({"rpm":30,"revs":1});
    let mut w = world_of(vec![m, cog(2, r(24.0) + r(48.0), 0.0, 48.0)], 0.0, 0.0);
    w.s.grid_base = 64.0;
    let g = w.resizer(1);
    w.set_teeth(&g, 800.0);
    let off_cap = w.cogs[1].n;
    w.s.ratios = 1.0;
    w.cogs[1].free = true;
    let g = w.resizer(1);
    w.set_teeth(&g, 800.0);
    let free_cap = w.cogs[1].n;
    check("free / ratio-snap-off cogs stay clamped at 240 teeth", off_cap == 240.0 && free_cap == 240.0,
        format!("off={off_cap}, free={free_cap}"));

    // --- 6c. Huge cogs (384t at 1/32 and 768t at 1/64): draw, fit on phone, mesh speed, hit-test, overlap/blocker
    for &(base, big_n, expected_rpm) in &[(32.0, 384.0, -30.0 * 24.0 / 384.0), (64.0, 768.0, -30.0 * 24.0 / 768.0)] {
        let mut m = cog(1, 0.0, 0.0, 24.0);
        m["motor"] = json!({"rpm":30,"revs":1});
        let bx = r(24.0) + r(big_n);
        let mut w = world_of(vec![m, cog(2, bx, 0.0, big_n)], 1.0, 0.0);
        w.s.grid_base = base;
        // Mesh & accurate driven speed
        let rpm_ok = w.contact(0, 1) == Some(cogs_sim::Contact::Mesh)
            && w.cogs[1].driver == Some(0)
            && (w.rpm(1) - expected_rpm).abs() < 1e-9
            && cogs_sim::note_text(w.size_bars(1)) == "2 bars";
        check(&format!("huge {big_n}t cog meshes with accurate driven speed"), rpm_ok,
            format!("contact={:?}, rpm={:.6} (exp {expected_rpm:.6}), size={}", w.contact(0, 1), w.rpm(1), cogs_sim::note_text(w.size_bars(1))));
        // Hit-test inside, near rim, and outside
        let br = w.cogs[1].radius();
        let pick_center = w.pick_cog(bx, 0.0, false, 12.0);
        let pick_rim = w.pick_cog(bx + br - 2.0, 0.0, false, 12.0);
        let pick_out = w.pick_cog(bx + br + 30.0, 0.0, false, 12.0);
        check(&format!("huge {big_n}t cog hit-tests cleanly (center/rim/outside)"),
            pick_center == Some(1) && pick_rim == Some(1) && pick_out.is_none(),
            format!("r={br:.1}, center={pick_center:?}, rim={pick_rim:?}, out={pick_out:?}"));
        // Headless Stage::fit_now + Stage::show on portrait phone viewport (360x780)
        let mut st = Stage::new();
        st.loaded(&w);
        let io = cogs::stage::StageIo::default();
        let phone = egui::vec2(360.0, 780.0);
        st.fit_now(&mut w, phone, &io);
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), phone)),
            time: Some(0.1),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ui| {
            let _ = st.show(ui, &mut w, &io);
        });
        let shape_count = full.shapes.len();
        full.textures_delta.clear();
        let fits_phone = w.s.zoom >= cogs::stage::ZMIN && (2.0 * br + 2.0 * r(24.0)) * w.s.zoom <= phone.x as f64;
        check(&format!("huge {big_n}t cog fits & draws cleanly on 360x780 phone"),
            fits_phone && shape_count > 0,
            format!("zoom={:.4} (ZMIN={}), span_px={:.1}, shapes={shape_count}", w.s.zoom, cogs::stage::ZMIN, (2.0 * br + 2.0 * r(24.0)) * w.s.zoom));
        // Overlap detection + blocked resize when growing toward big_n into a bystander
        let half_n = big_n / 2.0;
        let mut m = cog(1, 0.0, 0.0, 24.0);
        m["motor"] = json!({"rpm":30,"revs":1});
        let hx = r(24.0) + r(half_n);
        // Place bystander cog 9 right past half_n so growing to big_n (or any rung > half_n) overlaps it
        let bx_wall = r(24.0) + 2.0 * r(half_n) + r(12.0) + 10.0;
        let mut wb = world_of(vec![m, cog(2, hx, 0.0, half_n), cog(9, bx_wall, 0.0, 12.0)], 1.0, 0.0);
        wb.s.grid_base = base;
        wb.s.grid_set = 1.0; // straight: next rung above half_n is big_n
        let g = wb.resizer(1);
        let res = wb.set_teeth_info(&g, big_n);
        check(&format!("growing into wall toward {big_n}t reports Blocked by bystander id"),
            res == ResizeResult::Blocked { wanted: big_n, by: Some(9) } && wb.cogs[1].n == half_n && wb.overlaps() == 0,
            format!("{res:?}, n={}, overlaps={}", wb.cogs[1].n, wb.overlaps()));
    }
    // Two meshed 768t cogs side-by-side (width ~5867 px) still fit inside a 360x780 phone viewport with ZMIN=0.04
    let mut w2big = world_of(vec![cog(1, 0.0, 0.0, 768.0), cog(2, 2.0 * r(768.0), 0.0, 768.0)], 1.0, 0.0);
    w2big.s.grid_base = 64.0;
    let mut st2 = Stage::new();
    st2.loaded(&w2big);
    let io2 = cogs::stage::StageIo::default();
    let phone = egui::vec2(360.0, 780.0);
    st2.fit_now(&mut w2big, phone, &io2);
    let two_span_px = 4.0 * r(768.0) * w2big.s.zoom;
    check("two meshed 768t cogs fit on 360x780 phone with ZMIN=0.04",
        w2big.s.zoom >= cogs::stage::ZMIN && w2big.s.zoom < 0.1 && two_span_px <= phone.x as f64,
        format!("zoom={:.4}, span_px={two_span_px:.1}", w2big.s.zoom));

    // --- 7. Global ratio snap ON + coherent ratio snap toggle + undo/redo + old save preservation
    let cap_json = std::fs::read_to_string("../cogs/worlds/capstan.json").unwrap();
    let mut wc = World::from_str(&cap_json).unwrap();
    let saved_85 = wc.cog(4).unwrap().n;
    check("old save (capstan) loads untouched (cog 4 stays 85t, snap off)", saved_85 == 85.0 && !wc.snap_on(),
        format!("n={saved_85}, ratios={}, grid={}", wc.s.ratios, wc.s.grid));
    let mut st = Stage::new();
    st.loaded(&wc);
    let k0 = world_key(&wc);
    // Turning per-resize ratio snap ON does NOT alter existing cogs
    st.set_ratios(&mut wc, true);
    check("turning ratio snap ON keeps existing sizes until resized", wc.ratios_on() && !wc.grid_on() && wc.cog(4).unwrap().n == 85.0,
        format!("cog4={}, hint={:?}", wc.cog(4).unwrap().n, st.hint()));
    // Turning global ratio snap ON puts every fitting cog on the ladder and keeps ratio snap on
    let rep = st.set_grid(&mut wc, true, 32.0).unwrap();
    let unplaced: Vec<u32> = rep.unplaced.iter().map(|u| u.0).collect();
    let all_on = wc.cogs.iter().all(|c| wc.on_grid(c.n) || unplaced.contains(&c.id));
    check("turning global ratio snap ON puts every fitting cog on the ladder", wc.grid_on() && wc.ratios_on() && all_on,
        format!("resized={}, unplaced={unplaced:?}", rep.resized.len()));
    let k_global = world_key(&wc);
    // Turning ratio snap OFF while global is ON unlocks global too in one undoable step
    st.set_ratios(&mut wc, false);
    check("turning ratio snap OFF while global is ON unlocks global too", !wc.ratios_on() && !wc.grid_on(),
        format!("hint={:?}", st.hint()));
    st.undo(&mut wc);
    check("undo restores global + ratio snap ON", world_key(&wc) == k_global && wc.grid_on() && wc.ratios_on(), String::new());
    st.undo(&mut wc);
    st.undo(&mut wc);
    check("undoing back restores the untouched original capstan world", world_key(&wc) == k0 && wc.cog(4).unwrap().n == 85.0 && !wc.snap_on(), String::new());

    if ok {
        println!("ratio check: all passed");
    } else {
        println!("ratio check: FAILED");
        std::process::exit(1);
    }
}
