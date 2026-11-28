//! End-to-end app performance audit: per-block latency spikes across shipped worlds, Sync::step lock hold,
//! world serialization / undo commit cost, headless egui Stage::show + tessellation cost & triangle count,
//! and Web AudioWorklet (AudioSide::block) spike distribution.
//!   cargo run -p cogs-app --release --example app_perf_audit
use cogs::link::{self, AudioSide, QUANTUM};
use cogs::play;
use cogs::stage::deck::{Peaks, SampleLib};
use cogs::stage::edits::Edits;
use cogs::stage::{Sel, Stage, StageIo};
use cogs_dsp::{onset, Sample};
use cogs_sim::World;
use egui::{pos2, vec2, RawInput, Rect, ViewportId};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

const SR: f64 = 48_000.0;

fn pct_sorted(v: &[f64], p: f64) -> f64 {
    if v.is_empty() { return 0.0; }
    let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[idx.min(v.len() - 1)]
}

fn bench_world_blocks(name: &str, src: &str, block_frames: usize, secs: f64) {
    let mut w = World::from_str(src).unwrap();
    w.set_paused(false);
    let (sh, mut render, mut sync) = play::parts(w, SR as f32);
    sync.step(&sh);
    let (mut l, mut r) = (vec![0f32; block_frames], vec![0f32; block_frames]);
    // warm up 1.5 s so voices & reverb reach steady state
    let warm = (1.5 * SR / block_frames as f64) as usize;
    for i in 0..warm {
        render.block(&mut l, &mut r, 0.01);
        if i % 4 == 0 { sync.step(&sh); }
    }
    let blocks = (secs * SR / block_frames as f64) as usize;
    let mut times_us = Vec::with_capacity(blocks);
    let mut max_voices = 0usize;
    let t_all = Instant::now();
    for i in 0..blocks {
        let t0 = Instant::now();
        render.block(&mut l, &mut r, 0.01);
        times_us.push(t0.elapsed().as_nanos() as f64 / 1000.0);
        max_voices = max_voices.max(render.voices());
        // sync periodically outside the block timer
        if i % 8 == 0 { sync.step(&sh); }
    }
    let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
    let mut sorted = times_us.clone();
    sorted.sort_by(f64::total_cmp);
    let budget_us = block_frames as f64 / SR * 1e6;
    let p50 = pct_sorted(&sorted, 0.50);
    let p95 = pct_sorted(&sorted, 0.95);
    let p99 = pct_sorted(&sorted, 0.99);
    let max = *sorted.last().unwrap_or(&0.0);
    let mut sp = cogs::glow::Spectra::default(); sh.meters.glow_into(&mut sp); let active_taps = sp.taps.len();
    let avg_us = times_us.iter().sum::<f64>() / times_us.len() as f64;
    let pct_rt = avg_us / budget_us * 100.0;
    println!(
        "  {name:<20} {block_frames:3}f (budget {budget_us:5.0}us): avg {avg_us:6.1}us ({pct_rt:4.1}% RT) | p50 {p50:6.1} p95 {p95:6.1} p99 {p99:6.1} max {max:7.1}us | taps={active_taps:2} maxV={max_voices:2} (total {total_ms:.0}ms)"
    );
}

fn bench_sync_and_serde(name: &str, src: &str) {
    let mut w = World::from_str(src).unwrap();
    w.set_paused(false);
    let (sh, mut render, mut sync) = play::parts(w, SR as f32);
    sync.step(&sh);
    let (mut l, mut r) = (vec![0f32; 128], vec![0f32; 128]);
    for _ in 0..20 { render.block(&mut l, &mut r, 0.01); }

    // 1. Steady-state Sync::step (which holds sh.world.lock()!)
    let mut step_us = Vec::with_capacity(200);
    for _ in 0..200 {
        let t0 = Instant::now();
        sync.step(&sh);
        step_us.push(t0.elapsed().as_nanos() as f64 / 1000.0);
    }
    step_us.sort_by(f64::total_cmp);

    // 2. World::to_string() (autosave under sh.world.lock())
    let t_str = {
        let w = sh.world.lock().unwrap();
        let t0 = Instant::now();
        for _ in 0..20 { black_box(w.to_string()); }
        t0.elapsed().as_nanos() as f64 / 1000.0 / 20.0
    };

    // 3. Edits::commit (undo snapshot under sh.world.lock())
    let t_undo = {
        let w = sh.world.lock().unwrap();
        let mut ed = Edits::default();
        ed.reset(&w);
        let t0 = Instant::now();
        for _ in 0..20 { black_box(ed.commit(&w)); }
        t0.elapsed().as_nanos() as f64 / 1000.0 / 20.0
    };

    // 4. Web link::world_sig + world_message
    let (t_sig, t_msg) = {
        let w = sh.world.lock().unwrap();
        let t0 = Instant::now();
        for _ in 0..20 { black_box(link::world_sig(&w)); }
        let s = t0.elapsed().as_nanos() as f64 / 1000.0 / 20.0;
        let t1 = Instant::now();
        for _ in 0..20 { black_box(link::world_message(&w)); }
        let m = t1.elapsed().as_nanos() as f64 / 1000.0 / 20.0;
        (s, m)
    };

    println!(
        "  {name:<20} Sync::step p50={:6.1}us max={:6.1}us | to_string={:6.1}us | Edits::commit={:6.1}us | web world_sig={:6.1}us msg={:6.1}us",
        pct_sorted(&step_us, 0.5), *step_us.last().unwrap(), t_str, t_undo, t_sig, t_msg
    );
}

fn bench_web_worklet(name: &str, src: &str) {
    let mut side = AudioSide::new(SR as f32);
    let mut w = World::from_str(src).unwrap();
    w.set_paused(false);
    let msg = link::world_message(&w);
    let t0 = Instant::now();
    side.message(&msg);
    let apply_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // Warm up 1 s
    for q in 0..375u64 {
        side.block(q as f64 * QUANTUM as f64 / SR);
        side.clear_outbox();
    }
    let mut regular = Vec::new();
    let mut eighth = Vec::new();
    let mut out_bytes = 0usize;
    for q in 375..1125u64 {
        let t0 = Instant::now();
        side.block(q as f64 * QUANTUM as f64 / SR);
        let us = t0.elapsed().as_nanos() as f64 / 1000.0;
        if let Some(s) = side.outbox() {
            out_bytes = out_bytes.max(s.len());
            eighth.push(us);
        } else {
            regular.push(us);
        }
        side.clear_outbox();
    }
    regular.sort_by(f64::total_cmp);
    eighth.sort_by(f64::total_cmp);
    println!(
        "  {name:<20} apply_world={apply_ms:5.2}ms | normal q(128f) p50={:6.1}us max={:6.1}us | 8th-q (sync+post) p50={:6.1}us max={:6.1}us (outbox max {out_bytes} B)",
        pct_sorted(&regular, 0.5), *regular.last().unwrap_or(&0.0),
        pct_sorted(&eighth, 0.5), *eighth.last().unwrap_or(&0.0)
    );
}

#[derive(Clone, Copy)]
enum UiMode {
    Plain,
    DeckSheet { secs: f64, loop_len: f64 },
    NotesRoll,
    Bezel,
    Panel,
}

fn bench_ui_stage(label: &str, world_src: &str, mode: UiMode, paused: bool) {
    let mut text = world_src.to_string();
    let mut deck_id: Option<u32> = None;
    let mut lib = SampleLib::default();
    if let UiMode::DeckSheet { secs, loop_len } = mode {
        let mut j: serde_json::Value = serde_json::from_str(&text).unwrap();
        let probe = World::from_str(&text).unwrap();
        if let Some(on) = probe.readers.first().and_then(|r| r.on) {
            for c in j["cogs"].as_array_mut().unwrap() {
                if c["id"].as_u64() == Some(on as u64) {
                    c["track"]["dots"] = serde_json::json!([]);
                    c["track"]["deck"] = serde_json::json!({
                        "sample": "beat.wav", "start": 1.0, "len": loop_len, "level": 0.8,
                        "cues": [[0.0, loop_len], [4.0, 1.0]], "snap": true
                    });
                }
            }
            j["readers"].as_array_mut().unwrap().retain(|r| r["on"].as_u64() != Some(on as u64));
            text = j.to_string();
            deck_id = Some(on);
            let n = (44100.0 * secs) as usize;
            let s_l: Vec<f32> = (0..n).map(|i| ((i as f64 * 0.05).sin() * 0.4) as f32).collect();
            let smp = Sample { r: s_l.clone(), l: s_l, sr: 44100.0 };
            let t_ons = Instant::now();
            let ons = onset::detect(&smp);
            let ons_ms = t_ons.elapsed().as_secs_f64() * 1000.0;
            let t_pk = Instant::now();
            let pk = Peaks::with_onsets(&smp, &ons);
            let pk_ms = t_pk.elapsed().as_secs_f64() * 1000.0;
            println!("    [setup {secs:.0}s stereo] onset={ons_ms:.2}ms | Peaks::with_onsets={pk_ms:.2}ms | fine={} ({:.2} MB) | bins={}",
                pk.fine.len(), (pk.fine.len() * 4) as f64 / (1024.0 * 1024.0), pk.bins.len());
            lib.peaks.insert("beat.wav".into(), pk);
        }
    }
    let mut w = World::from_str(&text).unwrap();
    w.set_paused(paused);
    let mut stage = Stage::new();
    let size = vec2(360.0, 780.0); // 1080x2340 @ ppp=3
    let ppp = 3.0f32;
    let mut io = StageIo { heard: 0.0, safe_top: 28.0, safe_bottom: 16.0, busy: false, recording: false, can_record: false, midi_label: Some("MIDI"), midi_connected: false };
    stage.loaded(&w);
    stage.fit_now(&mut w, size, &io);
    match mode {
        UiMode::Plain => {}
        UiMode::DeckSheet { .. } => {
            if let Some(id) = deck_id {
                stage.lib = Arc::new(lib);
                stage.sel = Some(Sel::Cog(id));
                stage.open_deck(&w);
            }
        }
        UiMode::NotesRoll => {
            if let Some(c) = w.cogs.iter().find(|c| c.track.is_some()) {
                stage.sel = Some(Sel::Cog(c.id));
                stage.open_notes(&w);
            }
        }
        UiMode::Bezel => {
            if let Some(c) = w.cogs.first() {
                stage.sel = Some(Sel::Cog(c.id));
            }
        }
        UiMode::Panel => {
            stage.toggle_panel();
        }
    }

    let ctx = egui::Context::default();
    let mut show_us = Vec::new();
    let mut tess_us = Vec::new();
    let mut shapes_cnt = 0usize;
    let mut tris_cnt = 0usize;
    let mut verts_cnt = 0usize;
    let mut repaint_requested = 0usize;

    for frame in 0..80 {
        let t = frame as f64 / 60.0;
        if !paused { w.advance(t + 1.0 / 60.0, &mut |_| {}); }
        io.heard = t;
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)), time: Some(t), ..Default::default() };
        raw.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);

        let t0 = Instant::now();
        let full = ctx.run_ui(raw, |ui| {
            let _ = stage.show(ui, &mut w, &io);
        });
        let d_show = t0.elapsed().as_nanos() as f64 / 1000.0;

        let t1 = Instant::now();
        let prims = ctx.tessellate(full.shapes.clone(), ppp);
        let d_tess = t1.elapsed().as_nanos() as f64 / 1000.0;

        if frame >= 20 {
            show_us.push(d_show);
            tess_us.push(d_tess);
            shapes_cnt = full.shapes.len();
            let mut tris = 0usize;
            let mut verts = 0usize;
            for p in &prims {
                if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
                    tris += m.indices.len() / 3;
                    verts += m.vertices.len();
                }
            }
            tris_cnt = tris;
            verts_cnt = verts;
            if full.viewport_output.get(&ViewportId::ROOT).map_or(false, |v| v.repaint_delay.is_zero()) {
                repaint_requested += 1;
            }
        }
    }
    show_us.sort_by(f64::total_cmp);
    tess_us.sort_by(f64::total_cmp);
    println!(
        "  {label:<32} show p50={:6.1}us p99={:6.1}us | tess p50={:6.1}us | shapes={shapes_cnt:4} verts={verts_cnt:5} tris={tris_cnt:5} | repaint={repaint_requested}/60",
        pct_sorted(&show_us, 0.5), pct_sorted(&show_us, 0.99), pct_sorted(&tess_us, 0.5)
    );
}

fn bench_startup_and_sim() {
    println!("\n[5] Startup, Loading, Solve & Icon Rasterization");
    for (name, src) in cogs::WORLDS {
        let mut load_us = Vec::new();
        for _ in 0..20 {
            let t0 = Instant::now();
            let w = World::from_str(src).unwrap();
            load_us.push(t0.elapsed().as_nanos() as f64 / 1000.0);
            std::hint::black_box(w);
        }
        load_us.sort_by(f64::total_cmp);

        let mut w = World::from_str(src).unwrap();
        let mut solve_us = Vec::new();
        for _ in 0..200 {
            let t0 = Instant::now();
            w.solve();
            solve_us.push(t0.elapsed().as_nanos() as f64 / 1000.0);
        }
        solve_us.sort_by(f64::total_cmp);
        println!(
            "  {name:<20} World::from_str p50={:6.1}us ({:5} B) | World::solve p50={:5.1}us p99={:5.1}us",
            pct_sorted(&load_us, 0.5), src.len(), pct_sorted(&solve_us, 0.5), pct_sorted(&solve_us, 0.99)
        );
    }
    let ctx = egui::Context::default();
    let mut icons = cogs::stage::icons::Icons::default();
    let sample_icons = ["play", "pause", "undo", "redo", "cog", "arm", "pad", "reader", "belt", "string", "cam", "pit", "probe", "field", "deck", "notes", "trash", "menu", "share", "link"];
    let t0 = Instant::now();
    let mut hit = 0usize;
    for name in sample_icons {
        if icons.get(&ctx, name, false).is_some() { hit += 1; }
    }
    let ic_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("  Icons cold raster ({hit} icons @ 72x72 4x4 SS): {ic_ms:.2} ms total ({:.2} ms/icon)", ic_ms / hit.max(1) as f64);
}

fn main() {
    println!("=== cogs-app end-to-end perf audit ===\n");

    println!("[1] Shipped worlds: Render::block latency distribution (48 kHz)");
    for (name, src) in cogs::WORLDS {
        for n in [128usize, 192, 240] {
            bench_world_blocks(name, src, n, 4.0);
        }
    }

    println!("\n[2] Lock-held operations (Sync::step, autosave to_string, undo Edits::commit, web world_sig/msg)");
    for (name, src) in cogs::WORLDS {
        bench_sync_and_serde(name, src);
    }

    println!("\n[3] Web AudioWorklet (AudioSide::block 128f = 2667 us budget)");
    for (name, src) in cogs::WORLDS {
        bench_web_worklet(name, src);
    }

    println!("\n[4] Headless UI CPU cost (1080x2340 @ ppp=3, Stage::show runs UNDER sh.world.lock()!)");
    for (name, src) in cogs::WORLDS {
        bench_ui_stage(name, src, UiMode::Plain, false);
    }
    bench_ui_stage("Minimal + Deck Sheet (2s smp)", cogs::WORLDS[0].1, UiMode::DeckSheet { secs: 2.0, loop_len: 1.0 }, false);
    bench_ui_stage("Minimal + Deck Sheet (60s/8s!)", cogs::WORLDS[0].1, UiMode::DeckSheet { secs: 60.0, loop_len: 8.0 }, false);
    bench_ui_stage("Deep Dub House + Notes Roll Sheet", cogs::WORLDS[0].1, UiMode::NotesRoll, false);
    bench_ui_stage("Deep Dub House + Bezel Selected", cogs::WORLDS[0].1, UiMode::Bezel, false);
    bench_ui_stage("Deep Dub House + Panel Sheet", cogs::WORLDS[0].1, UiMode::Panel, false);
    bench_ui_stage("Deep Dub House (PAUSED, idle!)", cogs::WORLDS[0].1, UiMode::Plain, true);

    bench_startup_and_sim();
}
