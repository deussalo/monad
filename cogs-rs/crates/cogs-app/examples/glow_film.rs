//! A film of the stage with its sound: a world plays offline (the audio callback's own work, as `offline` does) while
//! the stage is drawn headless each video frame (EGL, as `snapshot` does), glow and all; frames and sound go to ffmpeg.
//! For looking at the glow without a phone.
//!
//! cargo run -p cogs-app --release --example glow_film -- [--world 0|1|2|PATH] [--secs 20] [--fps 30] [--size 720x1560]
//!   [--ppp 2] [--out /tmp/glow.mp4] [--ffmpeg /srv/rig/tools/ffmpeg] [--zoom-out 0.3] [--no-glow] [--still SECS:PNG]
//!   [--frames-ms 17,33] [--glow DIR] [--dump-glow DIR] [--theme ember|ice|rose] [--look nord|black|tokyo-night|...] [--open panel|notes|deck@SECS]
//! COGS_GLOW_BYTES=1 pretends half-float buffers are missing (the 8-bit fallback).
//! --glow DIR takes the glow's look from DIR without a rebuild: params.json (GlowParams' knobs, any subset) and
//! emit.frag, blur.frag, comp.frag (each optional; see the uniforms in stage/glow.rs). --dump-glow DIR writes the
//! built-in ones there (a starting point) and exits. A shader that fails to compile stops the film with its log.
//! The camera holds the fitted view, eases out to --zoom-out × it over the middle third (sources seen from far off),
//! and comes back. --still writes one frame as a PNG too (several allowed). --look draws in that app theme (stage/theme.rs),
//! the glow in its palette unless --theme or --glow says otherwise. --open opens that sheet at SECS (notes and deck on the
//! first reader's disc, made a deck for deck) and leaves the camera to the stage from then on (it frames the machine
//! above the sheet); the light's mean level above the sheet is logged each second, so a runaway trail shows.
use cogs::stage::{Sel, Stage, StageIo};
use egui::{pos2, vec2, RawInput, Rect, ViewportId};
use glow::HasContext;
use khronos_egl as egl;
use std::io::Write;
use std::sync::Arc;

fn arg<'a>(args: &'a [String], k: &str) -> Option<&'a str> { args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(|s| s.as_str()) }
fn pair(s: &str) -> (f32, f32) { let mut it = s.split(|c| c == ',' || c == 'x').map(|v| v.trim().parse::<f32>().unwrap()); (it.next().unwrap(), it.next().unwrap()) }

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let secs: f64 = arg(&args, "--secs").and_then(|s| s.parse().ok()).unwrap_or(20.);
    let fps: f64 = arg(&args, "--fps").and_then(|s| s.parse().ok()).unwrap_or(30.);
    let (pw, ph) = pair(arg(&args, "--size").unwrap_or("720x1560"));
    let (pw, ph) = (pw as i32, ph as i32);
    let ppp: f32 = arg(&args, "--ppp").and_then(|s| s.parse().ok()).unwrap_or(2.0);
    let out = arg(&args, "--out").unwrap_or("/tmp/glow.mp4").to_string();
    let ffmpeg = arg(&args, "--ffmpeg").unwrap_or("/srv/rig/tools/ffmpeg").to_string();
    let zoom_out: f64 = arg(&args, "--zoom-out").and_then(|s| s.parse().ok()).unwrap_or(0.3);
    let stills: Vec<(f64, String)> = args.iter().enumerate().filter(|(_, a)| *a == "--still")
        .filter_map(|(i, _)| args.get(i + 1)?.split_once(':').map(|(t, p)| (t.parse().unwrap(), p.to_string()))).collect();
    let size = vec2(pw as f32 / ppp, ph as f32 / ppp);
    let world_arg = arg(&args, "--world").unwrap_or("0");
    let text = match world_arg.parse::<usize>() { Ok(i) => cogs::WORLDS[i].1.to_string(), Err(_) => std::fs::read_to_string(world_arg).expect("world") };

    if std::env::var_os("EGL_PLATFORM").is_none() { std::env::set_var("EGL_PLATFORM", "surfaceless"); }
    let egl = egl::Instance::new(egl::Static);
    let display = unsafe { egl.get_display(egl::DEFAULT_DISPLAY) }.expect("egl display");
    egl.initialize(display).expect("egl init");
    egl.bind_api(egl::OPENGL_ES_API).expect("bind api");
    let attrs = [egl::RED_SIZE, 8, egl::GREEN_SIZE, 8, egl::BLUE_SIZE, 8, egl::ALPHA_SIZE, 8, egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::SURFACE_TYPE, egl::PBUFFER_BIT, egl::NONE];
    let config = egl.choose_first_config(display, &attrs).expect("config").expect("no config");
    let context = egl.create_context(display, config, None, &[egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE]).expect("context");
    let surface = egl.create_pbuffer_surface(display, config, &[egl::WIDTH, pw, egl::HEIGHT, ph, egl::NONE]).expect("pbuffer");
    egl.make_current(display, Some(surface), Some(surface), Some(context)).expect("make current");
    let gl = Arc::new(unsafe { glow::Context::from_loader_function(|s| egl.get_proc_address(s).map(|p| p as *const std::ffi::c_void).unwrap_or(std::ptr::null())) });
    let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false).expect("painter");

    // the sound, offline
    let open: Option<(String, f64)> = arg(&args, "--open").map(|o| { let (k, t) = o.split_once('@').unwrap_or((o, "0")); (k.to_string(), t.parse().expect("--open KIND@SECS")) });
    let mut world = cogs_sim::World::from_str(&text).expect("load");
    let first_disc = world.readers.first().and_then(|r| r.on);
    // a deck: the first reader's disc as one (silent without its sample, the other parts still sound)
    if open.as_ref().map_or(false, |o| o.0 == "deck") {
        let mut j: serde_json::Value = serde_json::from_str(&text).expect("world json");
        let on = first_disc.expect("a reader on a disc");
        for c in j["cogs"].as_array_mut().unwrap() { if c["id"].as_u64() == Some(on as u64) {
            c["track"]["dots"] = serde_json::json!([]);
            c["track"]["deck"] = serde_json::json!({"sample":"beat.wav","start":0.0,"len":2.0,"level":0.8,"cues":[[0.0,2.0],[4.0,1.0]],"styluses":cogs_sim::Deck::default().styluses});
        } }
        j["readers"].as_array_mut().unwrap().retain(|r| r["on"].as_u64() != Some(on as u64));
        world = cogs_sim::World::from_str(&j.to_string()).expect("load deck");
    }
    let sr = 48000.0f32;
    let (sh, mut render) = cogs::play::start(world, sr);
    let has_beat = open.as_ref().map_or(false, |o| o.0 == "deck") || sh.world.lock().unwrap().cogs.iter().any(|c| c.deck().is_some_and(|d| d.sample == "beat.wav"));
    if has_beat { sh.add_sample("beat.wav", deck_beat()) }
    std::thread::sleep(std::time::Duration::from_millis(500));
    sh.world.lock().unwrap().set_paused(false);
    let block = 160usize;
    let (mut l, mut r) = (vec![0f32; block], vec![0f32; block]);
    let mut pcm: Vec<i16> = Vec::new();
    let mut frames_done = 0usize;

    let vid = format!("{out}.video.mp4");
    let mut ff = std::process::Command::new(&ffmpeg)
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{pw}x{ph}"), "-r", &fps.to_string(), "-i", "-",
            "-vf", "vflip", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "20", "-preset", "veryfast", &vid])
        .stdin(std::process::Stdio::piped()).spawn().expect("ffmpeg");
    let mut pipe = ff.stdin.take().unwrap();

    if let Some(t) = arg(&args, "--look") { assert!(cogs::stage::theme::set_theme(t), "no theme {t}") }
    let mut stage = Stage::new();
    if let Some(d) = arg(&args, "--dump-glow") {
        std::fs::create_dir_all(d).unwrap();
        let s = stage.glow.shaders().clone();
        std::fs::write(format!("{d}/emit.frag"), &s.emit).unwrap();
        std::fs::write(format!("{d}/blur.frag"), &s.blur).unwrap();
        std::fs::write(format!("{d}/comp.frag"), &s.comp).unwrap();
        std::fs::write(format!("{d}/params.json"), serde_json::to_string_pretty(&stage.glow.params.to_json()).unwrap()).unwrap();
        eprintln!("wrote the built-in glow to {d}");
        return;
    }
    if let Some(d) = arg(&args, "--glow") {
        if let Ok(j) = std::fs::read_to_string(format!("{d}/params.json")) {
            stage.glow.params.merge_json(&serde_json::from_str(&j).expect("params.json is not JSON"));
            stage.glow.follow_theme = false;
        }
        let mut s = stage.glow.shaders().clone();
        for (f, dst) in [("emit.frag", &mut s.emit), ("blur.frag", &mut s.blur), ("comp.frag", &mut s.comp)] {
            if let Ok(src) = std::fs::read_to_string(format!("{d}/{f}")) { *dst = src }
        }
        stage.glow.set_shaders(s);
        eprintln!("glow from {d}: {}", stage.glow.params.to_json());
    }
    if args.iter().any(|a| a == "--no-glow") { stage.glow.params.on = false }
    if let Some(th) = arg(&args, "--theme") { stage.glow.params.theme(th); stage.glow.follow_theme = false }
    if has_beat {
        let mut lib = cogs::stage::deck::SampleLib::default();
        lib.peaks.insert("beat.wav".into(), cogs::stage::deck::Peaks::of(&deck_beat()));
        stage.lib = Arc::new(lib);
    }
    let ctx = egui::Context::default();
    let n_frames = (secs * fps) as usize;
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    let mut fit: Option<(f64, f64, f64)> = None;
    let mut spectra = cogs::glow::Spectra::default();
    let t0 = std::time::Instant::now();
    // --frames-ms 17,33: the stage's frame times cycle through these (a phone missing vsync now and then) instead of 1/fps
    let pattern: Vec<f64> = arg(&args, "--frames-ms").map(|s| s.split(',').map(|v| v.trim().parse::<f64>().unwrap() / 1000.).collect()).unwrap_or_default();
    let mut t_pat = 0.0;
    for k in 0..n_frames {
        let t = if pattern.is_empty() { k as f64 / fps } else { let t = t_pat; t_pat += pattern[k % pattern.len()]; t };
        // the sound up to this frame
        let want = ((t + 1. / fps) * sr as f64) as usize;
        while frames_done < want {
            render.block(&mut l, &mut r, 0.0);
            for i in 0..block { for x in [l[i], r[i]] { pcm.push((x.clamp(-1., 1.) * 32767.) as i16) } }
            frames_done += block;
        }
        sh.meters.glow_into(&mut spectra);
        stage.glow.feed(&spectra, t);
        let mut w = sh.world.lock().unwrap();
        let io = StageIo { heard: sh.heard(), safe_top: 0.0, safe_bottom: 0.0, ..Default::default() };
        if fit.is_none() { stage.fit_now(&mut w, size, &io); fit = Some((w.s.zoom, w.view.x, w.view.y)); }
        // the camera: held, out over the middle third, back
        let (z0, _, _) = fit.unwrap();
        let u = ((t / secs - 1. / 3.) * 3.).clamp(0., 1.);
        let bump = (std::f64::consts::PI * u).sin().powi(2);
        let opened = open.as_ref().map_or(false, |o| t >= o.1);
        if !opened { w.s.zoom = z0 * (1. - (1. - zoom_out) * bump) }
        if let Some((kind, at)) = &open {
            if (t - at).abs() < 0.5 / fps {
                stage.sel = first_disc.map(Sel::Cog);
                match kind.as_str() { "panel" => stage.toggle_panel(), "notes" => stage.open_notes(&w), "deck" => stage.open_deck(&w), k => panic!("--open {k}?") }
                eprintln!("t {t:.1}s: opened {kind}");
            }
        }
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)), time: Some(t), ..Default::default() };
        raw.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let full = ctx.run_ui(raw, |ui| { let _ = stage.show(ui, &mut w, &io); });
        drop(w);
        let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
        let mut td = full.textures_delta;
        unsafe { gl.viewport(0, 0, pw, ph); gl.clear_color(0.0, 0.0, 0.0, 1.0); gl.clear(glow::COLOR_BUFFER_BIT); }
        painter.paint_and_update_textures([pw as u32, ph as u32], full.pixels_per_point, &prims, &mut td);
        unsafe { gl.read_pixels(0, 0, pw, ph, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf))); }
        if let Some(e) = stage.glow.error.lock().unwrap().clone() { eprintln!("glow failed: {e}"); std::process::exit(2) }
        pipe.write_all(&buf).expect("ffmpeg pipe");
        for (st, path) in &stills {
            if (t - st).abs() < 0.5 / fps {
                let row = (pw * 4) as usize;
                let mut flipped = vec![0u8; buf.len()];
                for y in 0..ph as usize { flipped[y * row..(y + 1) * row].copy_from_slice(&buf[(ph as usize - 1 - y) * row..(ph as usize - y) * row]); }
                let f = std::fs::File::create(path).expect("png");
                let mut enc = png::Encoder::new(std::io::BufWriter::new(f), pw as u32, ph as u32);
                enc.set_color(png::ColorType::Rgba); enc.set_depth(png::BitDepth::Eight);
                enc.write_header().unwrap().write_image_data(&flipped).unwrap();
            }
        }
        if open.is_some() && k % fps as usize == 0 {
            // the light above the sheet: mean of the top third of the screen (GL rows are bottom up), 0..255
            let top = &buf[(pw * 4 * (ph - ph / 3)) as usize..];
            let m = top.chunks(4).map(|p| p[0] as f64 + p[1] as f64 + p[2] as f64).sum::<f64>() / (top.len() / 4) as f64 / 3.;
            eprintln!("t {t:.1}s · zoom {:.3} · mean {m:.1}", sh.world.lock().unwrap().s.zoom);
        }
        if k % (fps as usize * 2) == 0 { eprintln!("t {t:.1}s · {} taps · {:.1} s elapsed", spectra.taps.len(), t0.elapsed().as_secs_f64()); }
    }
    drop(pipe);
    ff.wait().expect("ffmpeg video");
    // the sound as a WAV, then both into one file
    let wav = format!("{out}.wav");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&wav).unwrap());
        let n = (pcm.len() * 2) as u32;
        f.write_all(b"RIFF").unwrap(); f.write_all(&(36 + n).to_le_bytes()).unwrap(); f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap(); f.write_all(&1u16.to_le_bytes()).unwrap(); f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&(sr as u32).to_le_bytes()).unwrap(); f.write_all(&(sr as u32 * 4).to_le_bytes()).unwrap(); f.write_all(&4u16.to_le_bytes()).unwrap(); f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap(); f.write_all(&n.to_le_bytes()).unwrap();
        for s in &pcm { f.write_all(&s.to_le_bytes()).unwrap() }
    }
    let st = std::process::Command::new(&ffmpeg).args(["-y", "-loglevel", "error", "-i", &vid, "-i", &wav, "-c:v", "copy", "-c:a", "aac", "-b:a", "160k", "-shortest", &out]).status().expect("ffmpeg mux");
    assert!(st.success(), "mux failed");
    let _ = std::fs::remove_file(&vid); let _ = std::fs::remove_file(&wav);
    painter.destroy();
    eprintln!("wrote {out}: {n_frames} frames in {:.1} s", t0.elapsed().as_secs_f64());
}

/// The deck's record for --open deck (snapshot's made-up beat): 8 s at 120 bpm, kick, snare, hats and a bass line.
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
        ((kick * 0.8 + snare + hat + bass) * (0.6 + 0.4 * (t / 8.0 * std::f64::consts::PI).sin())) as f32
    }).collect();
    cogs_dsp::Sample { r: l.clone(), l, sr }
}
