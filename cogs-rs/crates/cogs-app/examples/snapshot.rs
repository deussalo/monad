//! Headless snapshots of the stage: an EGL pbuffer (Mesa's software GL is enough), egui painted by egui_glow, read back
//! to a PNG. For looking at the stage without a phone.
//!
//! cargo run -p cogs-app --example snapshot -- [--world PATH] [--out PNG] [--size 1080x2340] [--ppp 3] [--t SECS]
//!   [--zoom Z --view X,Y] [--sel cog:2] [--paused] [--deck [--styluses N]] [--theme NAME] [--open panel|notes] [--editor TAB] [--pads] [--do "tap 100,200" --do "drag 100,200 300,400" ...]
//! Points in --do are in stage points (pixels / ppp). Each --do runs over a few frames before the snapshot.
//!   --decks: every disc a deck (no sheet open); --dup ID: a copy of cog ID square on it (a paste gone wrong);
//!   --deck-mods JSON: keys merged into --deck's record (its macros and routes, deck_mod.rs);
//!   --watch ID: cog ID's speed and place each frame. Ops besides tap/drag/hold/pinch: "press X,Y FRAMES" (a finger
//!   resting there that long), "drag2 AX,AY BX,BY CX,CY DX,DY" (two fingers at once, A to B and C to D).

use cogs::stage::{Sel, Stage, StageIo};
use egui::{pos2, vec2, Event, RawInput, Rect, TouchDeviceId, TouchId, TouchPhase, ViewportId};
use glow::HasContext;
use khronos_egl as egl;
use std::sync::Arc;

fn arg<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}
fn pair(s: &str) -> (f32, f32) {
    let mut it = s.split(|c| c == ',' || c == 'x').map(|v| v.trim().parse::<f32>().unwrap());
    (it.next().unwrap(), it.next().unwrap())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../cogs");
    let world_path = arg(&args, "--world").map(|s| s.to_string()).unwrap_or(format!("{root}/src/default-world.json"));
    let out = arg(&args, "--out").unwrap_or("/tmp/stage.png").to_string();
    let (pw, ph) = pair(arg(&args, "--size").unwrap_or("1080x2340"));
    let (pw, ph) = (pw as i32, ph as i32);
    let ppp: f32 = arg(&args, "--ppp").and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let t_end: f64 = arg(&args, "--t").and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let size = vec2(pw as f32 / ppp, ph as f32 / ppp);

    // GL: an ES 3 context on a pbuffer
    // no window system here: Mesa's surfaceless platform
    if std::env::var_os("EGL_PLATFORM").is_none() {
        std::env::set_var("EGL_PLATFORM", "surfaceless");
    }
    let egl = egl::Instance::new(egl::Static);
    let display = unsafe { egl.get_display(egl::DEFAULT_DISPLAY) }.expect("egl display");
    egl.initialize(display).expect("egl init");
    egl.bind_api(egl::OPENGL_ES_API).expect("bind api");
    let attrs = [egl::RED_SIZE, 8, egl::GREEN_SIZE, 8, egl::BLUE_SIZE, 8, egl::ALPHA_SIZE, 8, egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT,
        egl::SURFACE_TYPE, egl::PBUFFER_BIT, egl::NONE];
    let config = egl.choose_first_config(display, &attrs).expect("config").expect("no config");
    let ctx_attrs = [egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE];
    let context = egl.create_context(display, config, None, &ctx_attrs).expect("context");
    let surface = egl.create_pbuffer_surface(display, config, &[egl::WIDTH, pw, egl::HEIGHT, ph, egl::NONE]).expect("pbuffer");
    egl.make_current(display, Some(surface), Some(surface), Some(context)).expect("make current");
    let gl = unsafe {
        glow::Context::from_loader_function(|s| egl.get_proc_address(s).map(|p| p as *const std::ffi::c_void).unwrap_or(std::ptr::null()))
    };
    let gl = Arc::new(gl);
    let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false).expect("painter");

    // the world, run to t
    let mut text = std::fs::read_to_string(&world_path).expect("world");
    // --deck: the disc under the first reader made a deck disc with a made-up beat loaded (deck_beat), selected, its
    // sheet open; the readers that were on it gone (a deck has its own stylus; --styluses N gives it N, each added as
    // the deck sheet's + adds them)
    let deck = args.iter().any(|a| a == "--deck");
    let mut deck_id = None;
    if deck {
        let mut j: serde_json::Value = serde_json::from_str(&text).expect("world json");
        let probe = cogs_sim::World::from_str(&text).expect("load");
        let on = probe.readers.first().and_then(|r| r.on).expect("a reader on a disc");
        // flipped where the disc turns backwards, so the loop plays forwards
        let flip = probe.cog(on).map_or(false, |c| c.w < 0.0);
        for c in j["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) {
            c["track"]["dots"] = serde_json::json!([]);
            let mut d = cogs_sim::Deck::default();
            for _ in 1..arg(&args, "--styluses").map_or(1, |n| n.parse::<usize>().expect("--styluses N")) { d.add_stylus(); }
            c["track"]["deck"] = serde_json::json!({"sample":"beat.wav","start":2.0,"len":2.0,"level":0.8,"cues":[[0.0,2.0],[4.0,1.0]],"snap":true,"filter":-0.3,"res":0.4,"eq":[2.0,0.0,-6.0],"kill":[false,false,true],"semi":3,"flip":flip,"styluses":d.styluses});
            // --deck-mods JSON: keys merged into the deck's record (its macros and routes: {"mac":[..],"mods":[..]})
            if let Some(m) = arg(&args, "--deck-mods") {
                let m: serde_json::Value = serde_json::from_str(m).expect("--deck-mods json");
                for (k, v) in m.as_object().expect("--deck-mods object") { c["track"]["deck"][k] = v.clone(); }
            }
        } }
        j["readers"].as_array_mut().unwrap().retain(|r| r["on"].as_u64() != Some(on as u64));
        text = j.to_string();
        deck_id = Some(on);
    }
    if args.iter().any(|a| a == "--decks") || arg(&args, "--dup").is_some() {
        let mut j: serde_json::Value = serde_json::from_str(&text).expect("world json");
        if args.iter().any(|a| a == "--decks") {
            let mut ons = Vec::new();
            for c in j["cogs"].as_array_mut().unwrap() { if c["track"].is_object() {
                c["track"]["dots"] = serde_json::json!([]);
                c["track"]["deck"] = cogs_sim::Deck::default().to_json();
                ons.push(c["id"].clone());
            } }
            j["readers"].as_array_mut().unwrap().retain(|r| !ons.contains(&r["on"]));
        }
        if let Some(id) = arg(&args, "--dup").map(|s| s.parse::<u64>().unwrap()) {
            let top = j["cogs"].as_array().unwrap().iter().filter_map(|c| c["id"].as_u64()).max().unwrap_or(0).max(j["next"].as_u64().unwrap_or(0));
            let mut c = j["cogs"].as_array().unwrap().iter().find(|c| c["id"].as_u64() == Some(id)).expect("--dup id").clone();
            c["id"] = serde_json::json!(top + 1);
            eprintln!("dup: cog {} square on cog {id}", top + 1);
            j["cogs"].as_array_mut().unwrap().push(c);
            j["next"] = serde_json::json!(top + 2);
        }
        text = j.to_string();
    }
    let watch: Option<u32> = arg(&args, "--watch").map(|s| s.parse().unwrap());
    let mut w = cogs_sim::World::from_str(&text).expect("load");
    w.set_paused(false);
    let mut t = 0.0;
    while t < t_end {
        t = (t + 0.01).min(t_end);
        w.advance(t, &mut |_| {});
    }
    // --lead S: the heard time behind the sim, as on a phone (S of output latency and buffering)
    let lead: f64 = arg(&args, "--lead").and_then(|s| s.parse().ok()).unwrap_or(0.0);
    w.clock.view = t_end - lead;
    if args.iter().any(|a| a == "--ratios") {
        w.s.ratios = 1.0;
        w.solve();
    }
    // --run: the machine keeps advancing, a frame at a time, while the script plays
    let run = args.iter().any(|a| a == "--run");
    // --cogs: every cog's angle and speed before and after the script
    let show_cogs = args.iter().any(|a| a == "--cogs");
    fn cogs_now(w: &cogs_sim::World, label: &str) {
        for (i, c) in w.cogs.iter().enumerate() {
            eprintln!("{label} cog {:>2}: drawn {:+.6}  th {:.6}  tooth {:.6}  w {:+.5}  k {:+.4}  n {}  at {:.1},{:.1}  turns {}", c.id, cogs_sim::wrap(w.render_th(i)), c.th, c.tooth, c.w, c.k.unwrap_or(0.0), c.n, c.x, c.y, c.turns);
        }
    }
    if show_cogs {
        cogs_now(&w, "before");
    }
    if args.iter().any(|a| a == "--paused") {
        w.set_paused(true);
    }
    // --safe TOP,BOTTOM: the phone's insets in points (the Moto G57: 47,48 at ppp 2.5)
    let (safe_top, safe_bottom) = arg(&args, "--safe").map(pair).unwrap_or((0.0, 0.0));
    let mut io = StageIo { heard: t_end - lead, safe_top, safe_bottom, ..Default::default() };
    // --theme NAME: draw in that theme (nord, black, tokyo-night, catppuccin, gruvbox, everforest, kanagawa, rose-pine)
    if let Some(t) = arg(&args, "--theme") {
        if !cogs::stage::theme::set_theme(t) { panic!("no theme {t}: {:?}", cogs::stage::theme::THEMES.iter().map(|t| t.key).collect::<Vec<_>>()) }
    }
    let mut stage = Stage::new();
    match arg(&args, "--zoom") {
        Some(z) => {
            w.s.zoom = z.parse().unwrap();
            if let Some(v) = arg(&args, "--view") {
                let (x, y) = pair(v);
                w.view.x = x as f64;
                w.view.y = y as f64;
            }
        }
        None => stage.fit_now(&mut w, size, &io),
    }
    if let Some(s) = arg(&args, "--sel") {
        let (k, id) = s.split_once(':').unwrap();
        let id: u32 = id.parse().unwrap();
        stage.sel = Some(match k {
            "cog" => Sel::Cog(id),
            "pad" => Sel::Pad(id),
            "reader" => Sel::Reader(id),
            "arm" => Sel::Arm(id),
            "cam" => Sel::Cam(id),
            "pit" => Sel::Pit(id),
            "probe" => Sel::Probe(id),
            "field" => Sel::Field(id),
            "lfo" => Sel::Lfo(id),
            "string" => Sel::String(id),
            _ => panic!("sel kind"),
        });
    }

    if let Some(id) = deck_id {
        let s = deck_beat();
        let mut lib = cogs::stage::deck::SampleLib { folder: Some("Samples".into()), can_pick: true, ..Default::default() };
        lib.files = ["beat.wav", "amen break.flac", "pad in C.wav", "vocal chop 3.opus", "bass loop 120.m4a"].map(String::from).to_vec();
        lib.peaks.insert("beat.wav".into(), cogs::stage::deck::Peaks::of(&s));
        stage.lib = Arc::new(lib);
        if stage.sel.is_none() { stage.sel = Some(Sel::Cog(id)) }
        stage.open_deck(&w);
    }
    match arg(&args, "--open") {
        Some("notes") => stage.open_notes(&w),
        Some("panel") => stage.toggle_panel(),
        _ => {}
    }
    if args.iter().any(|a| a == "--vel") {
        if let Some(r) = &mut stage.roll {
            r.vel = true;
        }
    }

    // scripted touches: each op becomes frames of touch events
    let mut frames: Vec<Vec<Event>> = vec![vec![]; 2];
    let touch = |id: u64, phase, x: f32, y: f32| Event::Touch { device_id: TouchDeviceId(0), id: TouchId(id), phase, pos: pos2(x, y), force: None };
    for (i, a) in args.iter().enumerate() {
        if a != "--do" {
            continue;
        }
        let op = &args[i + 1];
        let mut parts = op.split_whitespace();
        match parts.next().unwrap() {
            "tap" => {
                let (x, y) = pair(parts.next().unwrap());
                frames.push(vec![touch(1, TouchPhase::Start, x, y)]);
                frames.push(vec![touch(1, TouchPhase::End, x, y)]);
                frames.extend(std::iter::repeat_with(Vec::new).take(30));
            }
            "dbl" => {
                let (x, y) = pair(parts.next().unwrap());
                for _ in 0..2 {
                    frames.push(vec![touch(1, TouchPhase::Start, x, y)]);
                    frames.push(vec![touch(1, TouchPhase::End, x, y)]);
                    frames.extend(std::iter::repeat_with(Vec::new).take(3));
                }
                frames.extend(std::iter::repeat_with(Vec::new).take(30));
            }
            "drag" | "hold" => {
                let (x0, y0) = pair(parts.next().unwrap());
                let (x1, y1) = parts.next().map(pair).unwrap_or((x0, y0));
                frames.push(vec![touch(1, TouchPhase::Start, x0, y0)]);
                if op.starts_with("hold") {
                    frames.extend(std::iter::repeat_with(Vec::new).take(40));
                }
                for k in 1..=20 {
                    let f = k as f32 / 20.0;
                    frames.push(vec![touch(1, TouchPhase::Move, x0 + (x1 - x0) * f, y0 + (y1 - y0) * f)]);
                }
                if !parts.next().map_or(false, |s| s == "keep") {
                    frames.push(vec![touch(1, TouchPhase::End, x1, y1)]);
                }
                frames.extend(std::iter::repeat_with(Vec::new).take(5));
            }
            "press" => {
                let (x, y) = pair(parts.next().unwrap());
                let n: usize = parts.next().unwrap().parse().unwrap();
                frames.push(vec![touch(1, TouchPhase::Start, x, y)]);
                frames.extend(std::iter::repeat_with(Vec::new).take(n));
                frames.push(vec![touch(1, TouchPhase::End, x, y)]);
                frames.extend(std::iter::repeat_with(Vec::new).take(5));
            }
            "drag2" => {
                let (ax, ay) = pair(parts.next().unwrap());
                let (bx, by) = pair(parts.next().unwrap());
                let (cx, cy) = pair(parts.next().unwrap());
                let (dx, dy) = pair(parts.next().unwrap());
                frames.push(vec![touch(1, TouchPhase::Start, ax, ay)]);
                frames.push(vec![touch(2, TouchPhase::Start, cx, cy)]);
                for k in 1..=20 {
                    let f = k as f32 / 20.0;
                    frames.push(vec![touch(1, TouchPhase::Move, ax + (bx - ax) * f, ay + (by - ay) * f), touch(2, TouchPhase::Move, cx + (dx - cx) * f, cy + (dy - cy) * f)]);
                }
                frames.push(vec![touch(1, TouchPhase::End, bx, by), touch(2, TouchPhase::End, dx, dy)]);
                frames.extend(std::iter::repeat_with(Vec::new).take(5));
            }
            "pinch" => {
                // pinch CX,CY D0 D1: two fingers about a centre spread from d0 to d1
                let (cx, cy) = pair(parts.next().unwrap());
                let d0: f32 = parts.next().unwrap().parse().unwrap();
                let d1: f32 = parts.next().unwrap().parse().unwrap();
                frames.push(vec![touch(1, TouchPhase::Start, cx - d0 / 2.0, cy)]);
                frames.push(vec![touch(2, TouchPhase::Start, cx + d0 / 2.0, cy)]);
                for k in 1..=20 {
                    let d = d0 + (d1 - d0) * k as f32 / 20.0;
                    frames.push(vec![touch(1, TouchPhase::Move, cx - d / 2.0, cy), touch(2, TouchPhase::Move, cx + d / 2.0, cy)]);
                }
                // "keep": the fingers stay down, to see what shows during the gesture
                if parts.next() != Some("keep") {
                    frames.push(vec![touch(2, TouchPhase::End, cx + d1 / 2.0, cy), touch(1, TouchPhase::End, cx - d1 / 2.0, cy)]);
                }
                frames.extend(std::iter::repeat_with(Vec::new).take(5));
            }
            // the Android Back button, through Stage::back
            "back" => {
                frames.push(vec![Event::Text("__back".into())]);
                frames.extend(std::iter::repeat_with(Vec::new).take(3));
            }
            "undo" => {
                frames.push(vec![Event::Text("__undo".into())]);
                frames.extend(std::iter::repeat_with(Vec::new).take(3));
            }
            // what the app does when a world is picked in the panel (ui.rs load)
            "load" => {
                frames.push(vec![Event::Text(format!("__load{}", parts.next().unwrap()))]);
                frames.extend(std::iter::repeat_with(Vec::new).take(3));
            }
            // pinchv CX,CY D0 D1: the same, the fingers one above the other
            "pinchv" => {
                let (cx, cy) = pair(parts.next().unwrap());
                let d0: f32 = parts.next().unwrap().parse().unwrap();
                let d1: f32 = parts.next().unwrap().parse().unwrap();
                frames.push(vec![touch(1, TouchPhase::Start, cx, cy - d0 / 2.0)]);
                frames.push(vec![touch(2, TouchPhase::Start, cx, cy + d0 / 2.0)]);
                for k in 1..=20 {
                    let d = d0 + (d1 - d0) * k as f32 / 20.0;
                    frames.push(vec![touch(1, TouchPhase::Move, cx, cy - d / 2.0), touch(2, TouchPhase::Move, cx, cy + d / 2.0)]);
                }
                frames.push(vec![touch(2, TouchPhase::End, cx, cy + d1 / 2.0), touch(1, TouchPhase::End, cx, cy - d1 / 2.0)]);
                frames.extend(std::iter::repeat_with(Vec::new).take(5));
            }
            "wait" => frames.extend(std::iter::repeat_with(Vec::new).take(parts.next().unwrap().parse().unwrap())),
            o => panic!("unknown op {o}"),
        }
    }
    frames.extend(std::iter::repeat_with(Vec::new).take(25));

    // --editor TAB: the wave synth editor open on the selected part (or the first reader), on that tab
    let mut editor = arg(&args, "--editor").and_then(|tab| {
        let part = match stage.sel { Some(Sel::Reader(i)) => cogs_sim::Part::Reader(i), Some(Sel::Pad(i)) => cogs_sim::Part::Pad(i), _ => cogs_sim::Part::Reader(w.readers.iter().find(|r| r.voice.kind == cogs_sim::VoiceKind::Wave)?.id) };
        let mut e = cogs::wave_ui::WaveEditor::open(&w, part, Some(std::path::PathBuf::from("/tmp/cogs-patches")))?;
        e.set_tab(tab);
        Some(e)
    });
    let ctx = egui::Context::default();
    let mut foreign = std::collections::HashSet::new();
    let mut time = 0.0;
    let n = frames.len();
    for (k, events) in frames.into_iter().enumerate() {
        // as egui-winit does on a phone: the first finger is also the pointer, so widgets take it
        let mut events = events;
        if events.iter().any(|e| matches!(e, Event::Text(t) if t == "__back")) {
            events.clear();
            eprintln!("frame {k}: back -> {}", stage.back(&mut w));
        }
        if events.iter().any(|e| matches!(e, Event::Text(t) if t == "__undo")) {
            events.clear();
            let v0 = w.readers.iter().map(|r| r.voice.ver).max();
            stage.undo(&mut w);
            eprintln!("frame {k}: undo said {:?}; newest reader version {v0:?} -> {:?}", stage.edits.last_change, w.readers.iter().map(|r| r.voice.ver).max());
        }
        if let Some(i) = events.iter().find_map(|e| match e { Event::Text(t) => t.strip_prefix("__load").and_then(|n| n.parse::<usize>().ok()), _ => None }) {
            events.clear();
            let mut nw = cogs_sim::World::from_str(cogs::WORLDS[i].1).unwrap();
            cogs::play::bump_versions(&w, &mut nw);
            let paused = w.clock.paused;
            w = nw;
            w.set_paused(paused);
            stage.loaded(&w);
            stage.fit_now(&mut w, size, &io);
        }
        let mut sim = Vec::new();
        for e in &events {
            if let Event::Touch { id: TouchId(1), phase, pos, .. } = e {
                sim.push(Event::PointerMoved(*pos));
                match phase {
                    TouchPhase::Start => sim.push(Event::PointerButton { pos: *pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }),
                    TouchPhase::End | TouchPhase::Cancel => { sim.push(Event::PointerButton { pos: *pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }); sim.push(Event::PointerGone) }
                    _ => {}
                }
            }
        }
        events.extend(sim);
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)), time: Some(time), events, ..Default::default() };
        raw.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        time += 1.0 / 60.0;
        if run && !w.clock.paused {
            let to = w.clock.sim_t + 1.0 / 60.0;
            w.advance(to, &mut |_| {});
            io.heard = to - lead;
        }
        let mut outs = Vec::new();
        let full = ctx.run_ui(raw, |ui| {
            if editor.is_some() { cogs::wave_ui::strip_foreign(ui.ctx(), &mut foreign); }
            // what the app tells the panel (ui.rs)
            stage.app = cogs::stage::panel::AppInfo { status: "No keyboard · tap Connect".into(), connected: false, world: Some(0),
                audio: [("rate Hz", "48000"), ("buffer ms", "40.0"), ("out ms", "113.0"), ("glitches", "0"), ("busy", "11%"), ("keys", "0"), ("notes", "38250")].iter().map(|(k, v)| (*k, v.to_string())).collect() };
            outs = stage.show(ui, &mut w, &io);
            if let Some(e) = editor.as_mut() { let ctx = ui.ctx().clone(); let _ = e.show_in(&ctx, &mut |f| f(&mut w)); }
        });
        for o in outs {
            eprintln!("frame {k}: {o:?}");
        }
        if let Some(ci) = watch.and_then(|id| w.cog_ix(id)) {
            let c = &w.cogs[ci];
            eprintln!("watch {k}: rpm {:+.2} at {:.1},{:.1}", c.w * 60.0 / std::f64::consts::TAU, c.x, c.y);
        }
        // paint every frame: it keeps the textures (fonts, icons) current, and the last one is read back
        let _ = (k, n);
        let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
        let mut td = full.textures_delta;
        unsafe {
            gl.viewport(0, 0, pw, ph);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        painter.paint_and_update_textures([pw as u32, ph as u32], full.pixels_per_point, &prims, &mut td);
    }
    if show_cogs {
        cogs_now(&w, "after ");
    }
    // --pads: where every pad stands after the script
    if args.iter().any(|a| a == "--pads") {
        for o in &w.pads {
            eprintln!("pad {:>2}: at {:.1},{:.1}", o.id, o.x, o.y);
        }
    }
    if let Some(r) = &stage.roll {
        eprintln!("roll: zoom across {:.3}, down {:.3}, scroll {:.0},{:.0}", r.zx, r.zy, r.sx, r.sy);
    }
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    unsafe {
        gl.read_pixels(0, 0, pw, ph, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
    }
    let row = (pw * 4) as usize;
    let mut flipped = vec![0u8; buf.len()];
    for y in 0..ph as usize {
        flipped[y * row..(y + 1) * row].copy_from_slice(&buf[(ph as usize - 1 - y) * row..(ph as usize - y) * row]);
    }
    let f = std::fs::File::create(&out).expect("png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), pw as u32, ph as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&flipped).unwrap();
    painter.destroy();
    eprintln!("wrote {out}: {} parts, zoom {:.3}, sel {:?}, group {}, undo {}, view {:.0},{:.0}, pins {}, hint {:?}", w.cogs.len() + w.pads.len() + w.readers.len(), w.s.zoom, stage.sel, stage.group.len(), stage.edits.can_undo(), w.view.x, w.view.y,
        w.cogs.iter().filter_map(|c| c.track.as_ref()).map(|t| t.dots.len()).sum::<usize>(), stage.hint());
}

/// A made-up beat for --deck: 8 s at 120 bpm, a kick on each beat, a snare on two and four, hats between, a bass line.
fn deck_beat() -> cogs_dsp::Sample {
    let sr = 44100.0;
    let n = (8.0 * sr) as usize;
    let mut seed = 1u32;
    let mut noise = || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 8) as f64 / (1u32 << 24) as f64 * 2.0 - 1.0 };
    let l: Vec<f32> = (0..n).map(|i| {
        let t = i as f64 / sr;
        let (b, u) = ((t / 0.5).floor() as i64, t % 0.5);
        let kick = (std::f64::consts::TAU * (50.0 + 90.0 * (-u * 30.0).exp()) * u).sin() * (-u * 9.0).exp();
        let nz = noise();
        let snare = if b % 2 == 1 { nz * (-u * 18.0).exp() * 0.6 } else { 0.0 };
        let h = (t - 0.25) % 0.5;
        let hat = if t >= 0.25 { nz * (-h * 60.0).exp() * 0.25 } else { 0.0 };
        let bass = (std::f64::consts::TAU * [55.0, 55.0, 65.4, 49.0][(b / 4 % 4) as usize] * t).sin() * 0.2 * (1.0 - (u * 1.6).min(1.0));
        let swell = 0.6 + 0.4 * (t / 8.0 * std::f64::consts::PI).sin();
        ((kick * 0.8 + snare + hat + bass) * swell) as f32
    }).collect();
    cogs_dsp::Sample { r: l.clone(), l, sr }
}
