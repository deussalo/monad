//! The web build's screen: the same stage as on Android, in a canvas (eframe's web runner). Its sound runs in an
//! AudioWorklet (cogs-worklet, driven by web/cogs-web.js); this side keeps its own copy of the machine for drawing and
//! editing, and keeps the worklet's in step (see link.rs). The page's glue is `window.cogs`.
use crate::link;
use crate::rec::{self, Rec, RecEv};
use crate::stage::{Sel, Stage, StageIo, StageOut};
use cogs_sim::World;
use eframe::egui;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

#[wasm_bindgen]
extern "C" {
    /// Post a message to the worklet (dropped until the sound has started).
    #[wasm_bindgen(js_namespace = cogs, js_name = send)]
    fn js_send(s: &str);
    /// The worklet's next state message, if one came.
    #[wasm_bindgen(js_namespace = cogs, js_name = poll)]
    fn js_poll() -> Option<String>;
    /// The sim time coming out of the speaker now, or < 0 while there is no sound.
    #[wasm_bindgen(js_namespace = cogs, js_name = heard)]
    fn js_heard() -> f64;
    /// The sound runs and the worklet is listening.
    #[wasm_bindgen(js_namespace = cogs, js_name = ready)]
    fn js_ready() -> bool;
    #[wasm_bindgen(js_namespace = cogs, js_name = connectMidi)]
    fn js_connect_midi();
    /// One line about the sound and the keyboards, for the panel.
    #[wasm_bindgen(js_namespace = cogs, js_name = status)]
    fn js_status() -> String;
    #[wasm_bindgen(js_namespace = cogs, js_name = buzz)]
    fn js_buzz(ms: u32);
    /// Choose the samples folder (or, where the browser has no folder picker, some audio files).
    #[wasm_bindgen(js_namespace = cogs, js_name = pickFolder)]
    fn js_pick_folder();
    /// Read, decode and send one of the folder's files to the worklet; the outcome comes from `sampleDone`.
    #[wasm_bindgen(js_namespace = cogs, js_name = loadSample)]
    fn js_load_sample(name: &str);
    #[wasm_bindgen(js_namespace = cogs, js_name = unloadSample)]
    fn js_unload_sample(name: &str);
    /// The folder's listing when it changed: `{"folder":name|null,"files":[..]}`.
    #[wasm_bindgen(js_namespace = cogs, js_name = samplesList)]
    fn js_samples_list() -> Option<String>;
    /// A load's outcome: `{"name","secs","bins":[..]}` or `{"name","err"}`.
    #[wasm_bindgen(js_namespace = cogs, js_name = sampleDone)]
    fn js_sample_done() -> Option<String>;
    /// A setting kept in the browser between visits (localStorage), or None.
    #[wasm_bindgen(js_namespace = cogs, js_name = prefGet)]
    fn js_pref_get(key: &str) -> Option<String>;
    #[wasm_bindgen(js_namespace = cogs, js_name = prefSet)]
    fn js_pref_set(key: &str, value: &str);
}

/// A decoded sample's transients, four numbers each: where a loop snaps (seconds, for the page to send back with its
/// peaks), then the attack's start, strength and high-band rise (for the worklet, with the sound, for keylock).
thread_local! { static FINE: std::cell::RefCell<std::collections::HashMap<String, (Vec<[i16; 2]>, f64)>> = Default::default(); }
/// The sample's waveform close up is kept here under its name, for the deck sheet's zoomed strip.
#[wasm_bindgen]
pub fn onsets(name: String, l: &[f32], r: &[f32], sr: f64) -> Vec<f64> {
    FINE.with(|f| { f.borrow_mut().insert(name, crate::stage::deck::fine_bins(l, r, sr)); });
    let s = cogs_dsp::Sample { l: l.to_vec(), r: r.to_vec(), sr };
    cogs_dsp::onset::detect(&s).into_iter()
        .flat_map(|o| [((o.t - cogs_dsp::onset::LEAD).max(0.0) * 1e5).round() / 1e5, o.t, o.strength as f64, o.hf as f64]).collect()
}

/// Start the app in the canvas with this id.
#[wasm_bindgen]
pub fn start(canvas_id: String) {
    wasm_bindgen_futures::spawn_local(async move {
        let Some(canvas) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(&canvas_id))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else { return };
        let r = eframe::WebRunner::new().start(canvas, eframe::WebOptions::default(), Box::new(|_cc| Ok(Box::new(WebApp::new())))).await;
        if let Err(e) = r { web_sys::console::error_1(&e) }
    });
}

pub struct WebApp {
    world: World,
    stage: Stage,
    panel: bool,
    world_ix: usize,
    fitted: bool,
    note: Option<(String, f64)>,
    /// signature of the world as last sent to the worklet, and when it was last checked
    sent: Option<u64>,
    checked: f64,
    ready: bool,
    wall: Option<f64>,
    stats: (u64, u64, u64, f64),
    balls: Option<link::BallsSnap>,
    part: u32,
    listen: String,
    listen_at: f64,
    rec: Option<Rec>,
    can_record: bool,
    /// auditions to let go of, at these times
    offs: Vec<(u32, f64)>,
    editor: Option<crate::wave_ui::WaveEditor>,
    foreign: std::collections::HashSet<u64>,
    /// The part the worklet has been asked to watch, and where it last said that part's modulated knobs are.
    watched: Option<u32>,
    mods: Vec<(u16, f32)>,
    samples: crate::stage::deck::SampleHost,
}

impl WebApp {
    pub fn new() -> Self {
        let world = World::from_str(crate::WORLDS[0].1).unwrap_or_else(|_| World::demo());
        if let Some(t) = js_pref_get("theme") { crate::stage::theme::set_theme(&t); }
        WebApp { world, stage: Stage::new(), panel: false, world_ix: 0, fitted: false, note: None, sent: None, checked: f64::NEG_INFINITY,
            ready: false, wall: None, stats: (0, 0, 0, 0.0), balls: None, part: u32::MAX, listen: String::new(), listen_at: f64::NEG_INFINITY, rec: None, can_record: false, offs: Vec::new(),
            editor: None, foreign: Default::default(), watched: None, mods: Vec::new(), samples: Default::default() }
    }
    fn keyboard_part(w: &World, sel: Option<Sel>) -> Option<u32> {
        match sel? {
            Sel::Reader(i) | Sel::Pad(i) | Sel::Pit(i) => Some(i),
            Sel::Cog(c) | Sel::Dot { cog: c, .. } => w.readers.iter().find(|r| r.on == Some(c)).map(|r| r.id),
            _ => None,
        }
    }
    fn load(&mut self, i: usize) {
        let Ok(mut nw) = World::from_str(crate::WORLDS[i].1) else { return };
        nw.set_paused(self.world.clock.paused);
        nw.clock.sim_t = self.world.clock.sim_t;
        nw.clock.view = self.world.clock.view;
        self.world = nw;
        self.stage.loaded(&self.world);
        self.world_ix = i; self.fitted = false; self.part = u32::MAX; self.sent = None;
    }
    /// The machine's own clock: to the heard time while there is sound, else to the wall clock.
    fn advance(&mut self, now: f64) {
        let dt = self.wall.map_or(0., |w| (now - w).clamp(0., 0.25));
        self.wall = Some(now);
        while let Some(s) = js_poll() {
            if let Ok(v) = serde_json::from_str::<Value>(&s) {
                self.stats = (
                    v.get("notes").and_then(|x| x.as_u64()).unwrap_or(self.stats.0),
                    v.get("events").and_then(|x| x.as_u64()).unwrap_or(self.stats.1),
                    v.get("voices").and_then(|x| x.as_u64()).unwrap_or(self.stats.2),
                    v.get("peak").and_then(|x| x.as_f64()).unwrap_or(self.stats.3),
                );
                self.mods.clear();
                if let Some(m) = v.get("mods").and_then(|x| x.as_array()) {
                    self.mods.extend(m.chunks_exact(2).filter_map(|c| Some((c[0].as_u64()? as u16, c[1].as_f64()? as f32))));
                }
                if let Some(evs) = v.get("rec").and_then(|x| x.as_array()) { self.take_rec(evs, now); }
                if let (Some(t), Some(seq)) = (v.get("taps"), v.get("gseq").and_then(|x| x.as_u64())) {
                    if let Some(sp) = crate::glow::Spectra::from_json(t, seq as u32) {
                        // the worklet's sim time is ahead of what is heard (its output queue): the light waits that long
                        let ahead = v.get("t").and_then(|x| x.as_f64()).map_or(0., |st| st - self.world.clock.sim_t);
                        self.stage.glow.delay = ahead.clamp(0., 0.5);
                        self.stage.glow.feed(&sp, now)
                    }
                }
                if v.get("balls").is_some() { self.balls = Some(link::BallsSnap::parse(&v)); }
            }
        }
        let ready = js_ready();
        if ready && !self.ready { self.sent = None; self.checked = f64::NEG_INFINITY; self.watched = None; }
        self.ready = ready;
        if self.world.clock.paused { return }
        let h = js_heard();
        let target = if ready && h >= 0. { h } else { self.world.clock.sim_t + dt };
        if target > self.world.clock.sim_t { self.world.advance(target, &mut |_| {}); }
        if let Some(r) = self.rec.as_mut() {
            let heard = self.world.clock.sim_t;
            if r.sweep(&mut self.world, heard) { self.checked = f64::NEG_INFINITY; }
            if std::mem::take(&mut r.reshaped) { self.stage.notes_changed(); }
        }
        if let Some(b) = &self.balls { b.apply(&mut self.world); }
    }
    /// Keep the worklet's machine in step with this one, and tell it the camera and what the keyboard plays.
    fn sync(&mut self, now: f64, force: bool, size: egui::Vec2) {
        if !self.ready { return }
        if force || now - self.checked > 0.15 {
            self.checked = now;
            let sig = link::world_sig(&self.world);
            if self.sent != Some(sig) { js_send(&link::world_message(&self.world)); self.sent = Some(sig); }
        }
        let part = self.rec.as_ref().map(|r| r.reader).or_else(|| Self::keyboard_part(&self.world, self.stage.sel)).unwrap_or(0);
        if part != self.part { self.part = part; js_send(&format!(r#"{{"type":"part","id":{part}}}"#)); }
        let watch = self.editor.as_ref().map(|e| e.part.id());
        if watch != self.watched {
            self.watched = watch;
            js_send(&match watch { Some(p) => format!(r#"{{"type":"watch","part":{p}}}"#), None => r#"{"type":"watch"}"#.into() });
        }
        if now - self.listen_at > 0.1 {
            self.listen_at = now;
            let (_, _, _, fit) = self.stage.fit_target(&self.world);
            let k = ((fit / self.world.s.zoom).ln() / 4f64.ln()).clamp(0., 1.);
            let e = k * k * (3. - 2. * k);
            let l = format!(r#"{{"type":"listen","vx":{:.1},"vy":{:.1},"zoom":{:.4},"w":{:.0},"h":{:.0},"e":{:.3}}}"#, self.world.view.x, self.world.view.y, self.world.s.zoom, size.x, size.y, e);
            if l != self.listen { js_send(&l); self.listen = l; }
        }
    }
}

impl WebApp {
    /// Record onto the selected plate, or end the take (one undo step).
    fn toggle_rec(&mut self, keyboard: bool, now: f64) {
        if let Some(r) = self.rec.take() {
            js_send(r#"{"type":"rec","on":false}"#);
            let n = r.n + r.erased;
            let at = self.world.clock.sim_t;
            let msg = r.stop(&mut self.world, at);
            if n > 0 { self.stage.mark_changed() }
            self.note = Some((msg, now));
        } else {
            match Rec::start(&mut self.world, self.stage.sel, keyboard, self.stage.rec_opts) {
                Ok((r, msg)) => { self.rec = Some(r); js_send(r#"{"type":"rec","on":true}"#); self.note = Some((msg, now)) }
                Err(e) => self.note = Some((e.into(), now)),
            }
        }
    }
    /// The keys the worklet heard while recording, onto the plate of this world (which then goes back to it).
    fn take_rec(&mut self, evs: &[Value], now: f64) {
        let Some(r) = self.rec.as_mut() else { return };
        if !r.live(&self.world) { js_send(r#"{"type":"rec","on":false}"#); self.rec = None; self.note = Some(("recording stopped: its plate is gone".into(), now)); return }
        let vc = self.world.s.vel_curve;
        for e in evs {
            let Some(a) = e.as_array() else { continue };
            let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.);
            let e = RecEv { on: n(0) != 0., note: n(1) as u8, vel: n(2) as u8, at: n(3) };
            if e.on { if let Some(m) = r.note_on(&mut self.world, e.note, e.vel, e.at, vc) { self.note = Some((m, now)) } } else { r.note_off(&mut self.world, e.note, e.at) }
        }
        self.checked = f64::NEG_INFINITY;
    }
}

impl WebApp {
    /// The samples: the page's listing and loads in, what the decks name asked for, what none names let go.
    fn step_samples(&mut self, now: f64) {
        while let Some(s) = js_samples_list() {
            let Ok(v) = serde_json::from_str::<Value>(&s) else { continue };
            let files = v.get("files").and_then(|f| f.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            self.samples.listed(v.get("folder").and_then(|f| f.as_str()).map(String::from), files, true);
        }
        while let Some(s) = js_sample_done() {
            let Ok(v) = serde_json::from_str::<Value>(&s) else { continue };
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let r = match v.get("err").and_then(|x| x.as_str()) {
                Some(e) => Err(e.to_string()),
                None => Ok({ let (fine, fine_dt) = FINE.with(|f| f.borrow_mut().remove(&name)).unwrap_or((Vec::new(), 1.0));
                    let fine_mips = std::sync::Arc::new(crate::stage::deck::build_fine_mips(&fine));
                    crate::stage::deck::Peaks {
                    fine: std::sync::Arc::new(fine), fine_dt, fine_mips,
                    secs: v.get("secs").and_then(|x| x.as_f64()).unwrap_or(0.),
                    bins: std::sync::Arc::new(v.get("bins").and_then(|b| b.as_array()).map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.) as f32).collect()).unwrap_or_default()),
                    onsets: std::sync::Arc::new(v.get("onsets").and_then(|b| b.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default()),
                } }),
            };
            if let Some(m) = self.samples.loaded(name, r) { self.note = Some((m, now)) }
        }
        if !self.samples.lib.can_pick { self.samples.listed(None, Vec::new(), true) }
        if let Some(l) = self.samples.step(&self.world, &mut |n| js_load_sample(n), &mut |n| js_unload_sample(n)) { self.stage.lib = l }
    }
}

impl Default for WebApp { fn default() -> Self { Self::new() } }

impl eframe::App for WebApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        self.advance(now);
        self.step_samples(now);
        let status = js_status();
        let connected = status.contains("keyboard:");
        let io = StageIo { heard: self.world.clock.sim_t, safe_top: 8.0, safe_bottom: 8.0, busy: self.panel || self.editor.is_some(), recording: self.rec.is_some(), can_record: self.can_record,
            midi_label: Some(if connected { "keyboard" } else { "MIDI" }), midi_connected: connected };
        let mut outs = Vec::new();
        let mut size = egui::Vec2::ZERO;
        crate::wave_ui::strip_foreign(&ctx, &mut self.foreign);
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            size = ui.max_rect().size();
            if !self.fitted { self.stage.fit_now(&mut self.world, size, &io); self.fitted = true }
            if self.stage.sheet_open() {
                let (notes, events, voices, peak) = self.stats;
                self.stage.app = crate::stage::panel::AppInfo { status: status.clone(), connected, world: Some(self.world_ix),
                    audio: vec![("keys", format!("{notes}")), ("notes", format!("{events}")), ("voices", format!("{voices}")), ("peak", format!("{peak:.2}"))] };
            }
            outs = self.stage.show(ui, &mut self.world, &io);
        });
        self.can_record = rec::target(&self.world, self.stage.sel).map_or(false, |(_, r)| r.is_some());
        let mut force = false;
        for o in outs {
            match o {
                StageOut::ConnectMidi => js_connect_midi(),
                StageOut::TogglePanel => self.panel = !self.panel,
                StageOut::Buzz(ms) => js_buzz(ms),
                StageOut::Changed | StageOut::Paused { .. } => force = true,
                StageOut::Audition { part, midi, key } => js_send(&format!(r#"{{"type":"audition","part":{},"midi":{},"key":{}}}"#, part.map(|p| p.id()).unwrap_or(0), midi, key)),
                StageOut::OpenEditor("patch") => {
                    let part = match self.stage.sel { Some(Sel::Reader(i)) => Some(cogs_sim::Part::Reader(i)), Some(Sel::Pad(i)) => Some(cogs_sim::Part::Pad(i)), Some(Sel::Pit(i)) => Some(cogs_sim::Part::Pit(i)), _ => None };
                    self.editor = part.and_then(|p| crate::wave_ui::WaveEditor::open(&self.world, p, None));
                    if self.editor.is_none() { self.note = Some(("This part's voice is a drum or a modal synth: only the wave synth has an editor so far.".into(), now)) }
                }
                StageOut::OpenEditor(kind) => self.note = Some((format!("The {kind} editor is being ported next."), now)),
                StageOut::Share(link) => { ctx.copy_text(link); self.note = Some(("share link copied".into(), now)) }
                StageOut::AuditionOff { key, after } => self.offs.push((key, now + after)),
                StageOut::SaveFile { name, .. } => self.note = Some((format!("Saving {name} from the web build comes next."), now)),
                StageOut::OpenFile => self.note = Some(("Opening files in the web build comes next.".into(), now)),
                StageOut::Record => self.toggle_rec(connected, now),
                StageOut::SampleFolder => js_pick_folder(),
                StageOut::LoadSample(n) => self.samples.want(&n, &mut |n| js_load_sample(n)),
                StageOut::LoadWorld(i) => { self.load(i); force = true }
                StageOut::Theme(key) => js_pref_set("theme", key),
            }
        }
        if let Some(ed) = self.editor.as_mut() {
            ed.live.clone_from(&self.mods);
            let w = &mut self.world;
            for o in ed.show_in(&ctx, &mut |f| f(w)) {
                match o {
                    crate::wave_ui::EditorOut::Audition(part) => js_send(&format!(r#"{{"type":"audition","part":{part},"midi":60,"key":2147479552}}"#)),
                    crate::wave_ui::EditorOut::Close => { self.editor = None; break }
                }
            }
        }
        self.offs.retain(|&(key, at)| if now >= at { js_send(&format!(r#"{{"type":"release","key":{key}}}"#)); false } else { true });
        if !self.offs.is_empty() { ctx.request_repaint(); }
        else if !self.ready { ctx.request_repaint_after(std::time::Duration::from_millis(16)); }
        else if let Some((_, at)) = &self.note { ctx.request_repaint_after(std::time::Duration::from_secs_f64((2.5 - (now - *at)).max(0.05))); }
        self.sync(now, force, size);
        if !self.ready {
            egui::Area::new(egui::Id::unique("tap")).anchor(egui::Align2::CENTER_TOP, [0.0, 12.0]).show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| ui.label("tap anywhere for sound"));
            });
        }
        if let Some((t, at)) = &self.note {
            if now - at > 2.5 { self.note = None } else {
                egui::Area::new(egui::Id::unique("note")).anchor(egui::Align2::CENTER_TOP, [0.0, 40.0]).show(&ctx, |ui| { egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(t.as_str())); });
            }
        }
        if self.panel { self.panel_ui(&ctx, &status) }
    }
}

impl WebApp {
    fn panel_ui(&mut self, ctx: &egui::Context, status: &str) {
        let mut open = true;
        let (notes, events, voices, peak) = self.stats;
        egui::Window::new("cogs").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -12.0]).show(ctx, |ui| {
            ui.label(status);
            if ui.add_sized([200.0, 44.0], egui::Button::new("Connect keyboard")).clicked() { js_connect_midi() }
            ui.separator();
            let mut load = None;
            ui.horizontal_wrapped(|ui| {
                for (i, (name, _)) in crate::WORLDS.iter().enumerate() {
                    if ui.add_sized([100.0, 40.0], egui::Button::new(*name).selected(i == self.world_ix)).clicked() { load = Some(i) }
                }
            });
            if let Some(i) = load { self.load(i) }
            ui.separator();
            ui.label(format!("keys {notes} · machine notes {events} · voices {voices} · peak {peak:.2}"));
        });
        if !open { self.panel = false }
    }
}
