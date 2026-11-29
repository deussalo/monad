//! The machine and the sound, together on the audio thread.
//!
//! Each audio block the callback advances the world to the block's end and turns every sound it makes into an engine
//! command at the exact frame it falls on: no lookahead, so a turned knob or a played key is heard in the next block.
//! The world sits behind a mutex the UI edits under; the callback only `try_lock`s it, and if the UI holds it, the
//! machine catches up the next block. Everything slow (compiling a patch, parsing JSON) happens on the sync thread,
//! which watches the world and hands the audio thread ready-made values through a ring.
use crate::midi::Midi;
use cogs_dsp::{fields::FieldParams, ClimaxParams, CompiledPatch, Cmd, DeckProg, DeckSet, DrumVoice, Engine, ModalVoice, MotionProg, Sample, Sends, Strike, WavePatch};
use cogs_sim::{Deck, Event, VoiceKind, World};
use rtrb::{Consumer, Producer, RingBuffer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// What the UI reads back from the audio thread.
#[derive(Default)]
pub struct Meters {
    pub sample_rate: AtomicU32,
    pub block: AtomicU32,
    pub buffer: AtomicU32,
    pub burst: AtomicU32,
    /// Measured output latency, microseconds (frames queued ahead of the speaker).
    pub latency_us: AtomicU32,
    pub notes: AtomicU64,
    pub last_note: AtomicU32,
    pub xruns: AtomicU32,
    /// The sim time now coming out of the speaker, as f64 bits: what the stage draws.
    pub heard: AtomicU64,
    pub events: AtomicU64,
    /// The audio thread's whole CPU use over the last half second, % of one core (what `top` shows for it).
    pub busy: AtomicU32,
    /// The slowest callback of the last half second, % of the time its frames last: at 100 it is late.
    pub busy_peak: AtomicU32,
    /// Blocks rendered, those that found the world locked by the UI, and the most sim time owed by that, microseconds
    /// (the reader takes and resets the last).
    pub blocks: AtomicU64,
    pub lock_misses: AtomicU64,
    pub owed_max_us: AtomicU32,
    /// Machine notes that reached the engine after their own frame had gone (the world was held too long).
    pub late_notes: AtomicU64,
    /// Blocks whose sound went to NaN or infinity (silenced, every voice stopped).
    pub bad_blocks: AtomicU64,
    /// The last block's peak, thousandths of full scale.
    pub peak_milli: AtomicU32,
    /// The loudest sample in the last half second, as f32 bits: what the engine hands the output, before the device.
    pub out_peak: AtomicU32,
    /// A test: the output silenced at the very last stage, after the engine, so a noise that stays is not the app's samples.
    pub test_mute: AtomicBool,
    /// The part the synth editor has open, plus one (0: none).
    pub watch: AtomicU32,
    /// Which part `mods` is about, plus one, and how many of them count.
    pub mod_part: AtomicU32,
    pub mod_n: AtomicU32,
    /// Where the part's newest note has each modulated knob: knob index << 16 | position 0..65535.
    pub mods: [AtomicU32; MOD_SLOTS],
    /// Off-audio-thread glow analyser (drained at display rate on UI thread, or every 8 quanta on Web; never locked on audio thread).
    glow: Mutex<Option<cogs_dsp::tap::TapAnalyser>>,
    pub glow_seq: AtomicU32,
}
pub const MOD_SLOTS: usize = 32;
impl Meters {
    /// Attach the engine's lock-free tap consumer for off-thread glow spectrum analysis.
    pub fn set_tap_consumer(&self, fs: f64, rx: Option<cogs_dsp::tap::TapConsumer>) {
        if let Ok(mut g) = self.glow.lock() {
            *g = rx.map(|c| cogs_dsp::tap::TapAnalyser::new(fs, c));
        }
    }
    /// Drain any pending audio tap chunks and run spectrum analysis into a glow frame (UI thread / native).
    pub fn glow_into(&self, g: &mut crate::glow::Spectra) {
        g.taps.clear();
        if let Ok(mut guard) = self.glow.lock() {
            if let Some(an) = guard.as_mut() {
                if an.drain() {
                    self.glow_seq.fetch_add(1, Relaxed);
                }
                for o in an.out() {
                    if o.id == cogs_dsp::tap::NO_TAP { continue }
                    g.taps.push(crate::glow::Tap { id: o.id, level: o.level, bands: o.bands });
                }
            }
        }
        g.seq = self.glow_seq.load(Relaxed);
    }
    /// Incremental tap ingest (Web AudioWorklet): drain pending chunks into slot biquads without running FFTs yet.
    pub fn glow_ingest(&self) {
        if let Ok(mut guard) = self.glow.try_lock() {
            if let Some(an) = guard.as_mut() { an.ingest(); }
        }
    }
    /// Incremental tap frame start (Web AudioWorklet): compute levels and queue active slots for paced FFTs.
    pub fn glow_begin(&self) {
        if let Ok(mut guard) = self.glow.try_lock() {
            if let Some(an) = guard.as_mut() { let _ = an.begin_frame(); }
        }
    }
    /// Incremental tap FFT step (Web AudioWorklet): run up to `max_slots` queued FFTs on this quantum.
    pub fn glow_step(&self, max_slots: usize) {
        if let Ok(mut guard) = self.glow.try_lock() {
            if let Some(an) = guard.as_mut() { let _ = an.step_fft(max_slots); }
        }
    }
    /// Finish any remaining queued tap FFTs and read out the completed glow frame (Web AudioWorklet post).
    pub fn glow_take(&self, g: &mut crate::glow::Spectra) {
        g.taps.clear();
        if let Ok(mut guard) = self.glow.try_lock() {
            if let Some(an) = guard.as_mut() {
                if an.finish_frame() {
                    self.glow_seq.fetch_add(1, Relaxed);
                }
                for o in an.out() {
                    if o.id == cogs_dsp::tap::NO_TAP { continue }
                    g.taps.push(crate::glow::Tap { id: o.id, level: o.level, bands: o.bands });
                }
            }
        }
        g.seq = self.glow_seq.load(Relaxed);
    }
}
impl Meters {
    pub fn set_watch(&self, part: Option<u32>) { self.watch.store(part.map_or(0, |p| p + 1), Relaxed) }
    /// The modulated knobs of `part` as the audio last had them: (knob, position 0..1).
    pub fn watched(&self, part: u32, out: &mut Vec<(u16, f32)>) {
        out.clear();
        if self.mod_part.load(Relaxed) != part + 1 { return }
        let n = (self.mod_n.load(Relaxed) as usize).min(MOD_SLOTS);
        out.extend(self.mods[..n].iter().map(|m| { let x = m.load(Relaxed); ((x >> 16) as u16, (x & 0xffff) as f32 / 65535.) }));
    }
}

/// Where the camera is, for the listener: a sound pans across the open stage and darkens off it (stage.js heard()).
#[derive(Clone, Copy, Debug)]
pub struct Listen { pub vx: f64, pub vy: f64, pub zoom: f64, pub w: f64, pub h: f64, pub e: f32 }
impl Default for Listen { fn default() -> Self { Listen { vx: 0., vy: 0., zoom: 1., w: 400., h: 800., e: 0. } } }
impl Listen {
    fn heard(&self, x: f64, y: f64) -> (f32, f32, f32) {
        let (sx, sy) = ((x - self.vx) * self.zoom, (y - self.vy) * self.zoom);
        let pan = (sx / (self.w * 0.6)).clamp(-0.85, 0.85);
        let out = ((-self.w / 2. - sx).max(sx - self.w / 2.).max(-self.h / 2. - sy).max(sy - self.h / 2.).max(0.)) / self.w.max(self.h).max(1.);
        let dark = 1. - (-out * 1.6).exp();
        (pan as f32, (1. - 0.6 * dark) as f32, dark as f32)
    }
}

/// How a part sounds, ready for the audio thread.
#[derive(Clone, Copy, Debug)]
pub enum Prep {
    Wave { level: f32, vel_sense: f32 },
    Modal { voice: ModalVoice, level: f32, vel_sense: f32 },
    Drum { voice: DrumVoice, level: f32, vel_sense: f32 },
    /// A string: its own modal strike (pluckSound).
    Str { bar: bool, decay: f64, damp: f64, hard: f64, level: f32, vel_sense: f32 },
}

enum Ctl {
    Patch(u32, Arc<CompiledPatch>),
    Prep(u32, Prep),
    Remove(u32),
    Cmd(Cmd),
    /// A motion whose start is in sim seconds (in `prog.f0`), turned into a frame on the audio thread.
    Motion(u32, u8, Option<MotionProg>),
    /// A turntable's motion, its start in sim seconds as `Motion`'s.
    DeckPos(u32, Option<DeckProg>),
    /// A motion on a deck's macro (by stylus), as `Motion`.
    DeckMotion(u32, u8, Option<MotionProg>),
}

/// A deck's macros and routes as the audio side takes them (cogs-sim deck_mod.rs: the knobs' sweeps and places).
pub fn deck_mod(d: &Deck) -> cogs_dsp::DeckMod {
    use cogs_sim::deck_mod::{knob_norm, knob_range, knob_value, DECK_KNOBS};
    let mut m = cogs_dsp::DeckMod { on: !d.mods.routes.is_empty(), ..Default::default() };
    for k in 0..DECK_KNOBS.len().min(cogs_dsp::deck::DECK_KNOBS) {
        let (a, b) = knob_range(k);
        m.lo[k] = a as f32; m.hi[k] = b as f32; m.base[k] = knob_norm(k, knob_value(d, k)) as f32;
    }
    m.mac = d.mods.mac.map(|x| x as f32);
    for r in &d.mods.routes { m.amt[r.src as usize][r.dst as usize] = r.amt as f32 }
    m
}

/// Before a whole world replaces another: start the new voices' versions past every old one, so the sync thread
/// recompiles each patch even where a part id is reused.
pub fn bump_versions(old: &World, new: &mut World) {
    let base = old.pads.iter().map(|o| o.voice.ver).chain(old.readers.iter().map(|o| o.voice.ver)).chain(old.pits.iter().map(|o| o.voice.ver)).max().unwrap_or(0).wrapping_add(1);
    for v in new.pads.iter_mut().map(|o| &mut o.voice).chain(new.readers.iter_mut().map(|o| &mut o.voice)).chain(new.pits.iter_mut().map(|o| &mut o.voice)) { v.ver = v.ver.wrapping_add(base) }
}

/// A key the audio thread heard while recording, stamped with the sim time heard with it (see rec.rs).
#[derive(Clone, Copy, Debug)]
pub struct RecEv { pub on: bool, pub note: u8, pub vel: u8, pub at: f64 }

/// Everything the threads share.
pub struct Shared {
    pub world: Mutex<World>,
    pub listen: Mutex<Listen>,
    pub meters: Meters,
    /// The part the keyboard plays (0: the first synth reader).
    pub midi_part: AtomicU32,
    pub velcurve: AtomicU32,
    midi_tx: Mutex<Producer<Midi>>,
    pub running: AtomicBool,
    /// The output is parked: the machine is paused with the app out of sight.
    pub idle: AtomicBool,
    /// Mirror of `world.clock.paused` so JNI/supervisor can query playback state without locking `world`.
    pub paused: AtomicBool,
    /// How far ahead of the sound the machine runs, in frames (see `Render::set_lookahead`).
    pub lookahead: AtomicU64,
    /// Keys go to `rec` too, stamped with the sim time heard with them, while this is set.
    pub recording: AtomicBool,
    pub rec: Mutex<Consumer<RecEv>>,
    /// Samples loaded this session, by name: kept in memory only, never in the save. A turntable names one.
    pub samples: Mutex<HashMap<String, Arc<Sample>>>,
    /// Each sample's attacks, found as it loads (never on the audio thread), for keylock; kept with the sample, so
    /// the audio thread never frees the last of them.
    pub onsets: Mutex<HashMap<String, Arc<Vec<cogs_dsp::onset::Onset>>>>,
    /// Bumped on each load, so turntables naming a sample just loaded pick it up.
    pub samples_ver: AtomicU32,
}
impl Shared {
    /// Keep a decoded sample under `name` (replacing one of that name) for turntables to play.
    pub fn add_sample(&self, name: &str, s: Sample) { let o = cogs_dsp::onset::detect(&s); self.add_sample_with(name, s, o) }
    /// As `add_sample`, with its attacks already found.
    pub fn add_sample_with(&self, name: &str, s: Sample, onsets: Vec<cogs_dsp::onset::Onset>) {
        if let Ok(mut m) = self.onsets.lock() { m.insert(name.to_string(), Arc::new(onsets)); }
        if let Ok(mut m) = self.samples.lock() { m.insert(name.to_string(), Arc::new(s)); }
        self.samples_ver.fetch_add(1, Relaxed);
    }
    pub fn midi(&self, m: Midi) { if let Ok(mut p) = self.midi_tx.lock() { let _ = p.push(m); } }
    pub fn heard(&self) -> f64 { f64::from_bits(self.meters.heard.load(Relaxed)) }
}

pub struct Render {
    sh: Arc<Shared>,
    engine: Engine,
    midi: Consumer<Midi>,
    ctl: Consumer<Ctl>,
    dead: Producer<Arc<CompiledPatch>>,
    dead_decks: Producer<DeckSet>,
    parts: HashMap<u32, Prep>,
    sr: f64,
    /// The frame the world has been advanced to, and the sim time there.
    horizon: u64,
    sim_at_horizon: f64,
    held: [u32; 128],
    sustain: bool,
    sustained: [bool; 128],
    listen: Listen,
    velcurve: f64,
    rec: Producer<RecEv>,
    /// The sim time this block starts on: heard together with a key played now.
    t_now: f64,
    /// `meters.watch` as the engine has been told it.
    watching: u32,
}

const MIDI_KEY: u32 = 0x4000_0000;
/// Turntable loops get anti-alias levels up to this long (seconds), and the levels kept come to at most this many
/// seconds of loop (about 0.9 x the loop's own memory each: 120 s of 44.1 kHz stereo is some 37 MB).
const MIPS_MAX_LEN: f64 = 20.0;
const MIPS_BUDGET: f64 = 120.0;

/// Make the threads' plumbing and the engine (slow: wavetables and buffers; call it off the audio thread), and start
/// the sync thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn start(world: World, sr: f32) -> (Arc<Shared>, Render) {
    let (sh, render, mut sync) = parts(world, sr);
    let s2 = sh.clone();
    std::thread::Builder::new().name("cogs-sync".into()).spawn(move || {
        while s2.running.load(Relaxed) {
            // with the sound parked (out of sight and paused) nothing changes: no work, hardly any wakeups
            if s2.idle.load(Relaxed) { std::thread::sleep(std::time::Duration::from_millis(250)); continue }
            sync.step(&s2); std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }).ok();
    (sh, render)
}

/// The plumbing, the engine and the sync step, without a thread: where there are no threads (the web's audio
/// worklet) the audio side calls `Sync::step` itself every 20 ms or so.
pub fn parts(world: World, sr: f32) -> (Arc<Shared>, Render, Sync) {
    let (mp, mc) = RingBuffer::new(1024);
    let (cp, cc) = RingBuffer::new(4096);
    let (dp, dc) = RingBuffer::new(256);
    let (ddp, ddc) = RingBuffer::new(64);
    let (rp, rc) = RingBuffer::new(512);
    let velcurve = world.s.vel_curve;
    let paused = world.clock.paused;
    let sim_t0 = world.clock.sim_t;
    let sh = Arc::new(Shared { world: Mutex::new(world), listen: Mutex::new(Listen::default()), meters: Meters::default(), midi_part: AtomicU32::new(0),
        velcurve: AtomicU32::new((velcurve as f32).to_bits()), midi_tx: Mutex::new(mp), running: AtomicBool::new(true), idle: AtomicBool::new(false), paused: AtomicBool::new(paused), lookahead: AtomicU64::new(0),
        recording: AtomicBool::new(false), rec: Mutex::new(rc), samples: Mutex::new(HashMap::new()), onsets: Mutex::new(HashMap::new()), samples_ver: AtomicU32::new(0) });
    // Room for the busiest shipped world: native pre-allocates full pools; Web starts lean and grows FX pools on demand
    // when a patch/field enables them (cuts AudioWorklet startup RAM from ~70 MB to ~15 MB and init latency by ~8x).
    #[cfg(target_arch = "wasm32")]
    let cfg = cogs_dsp::EngineConfig { parts: 32, rack_delays: 0, rack_verbs: 0, field_verbs: 1, modal_voices: 48, drum_voices: 48 };
    #[cfg(not(target_arch = "wasm32"))]
    let cfg = cogs_dsp::EngineConfig { parts: 96, rack_delays: 24, rack_verbs: 12, field_verbs: 8, modal_voices: 64, drum_voices: 64 };
    let mut engine = Engine::with_config(sr, cfg);
    sh.meters.set_tap_consumer(sr as f64, engine.take_tap_consumer());
    let render = Render { sh: sh.clone(), engine, midi: mc, ctl: cc, dead: dp, dead_decks: ddp, parts: HashMap::with_capacity(512), sr: sr as f64, horizon: 0, sim_at_horizon: sim_t0, held: [0; 128],
        sustain: false, sustained: [false; 128], listen: Listen::default(), velcurve, rec: rp, t_now: 0., watching: 0 };
    (sh, render, Sync::new(cp, dc, ddc))
}

/// The patch a wave voice means. A save from the HTML build carries the whole patch; a new part carries only its preset.
/// The part's own octave and semitones fold into the patch's tune, as waveVoice does.
pub fn wave_patch(raw: &serde_json::Map<String, Value>) -> WavePatch {
    let mut j = Value::Object(raw.clone());
    if raw.get("osc").is_none() {
        let name = raw.get("preset").and_then(|v| v.as_str()).unwrap_or("pluck");
        let mut p = WavePatch::preset(name).or_else(|| WavePatch::preset("pluck")).unwrap();
        let mut pj = p.to_json();
        if let (Some(o), Value::Object(m)) = (pj.as_object_mut(), &j) { for k in ["note", "octave", "semi"] { if let Some(v) = m.get(k) { o.insert(k.into(), v.clone()); } } }
        j = pj; p = WavePatch::from_json(&j); let _ = p;
    }
    let (oct, semi) = (num(&j, "octave"), num(&j, "semi"));
    if oct != 0. || semi != 0. {
        if let Some(t) = j.get_mut("tune").and_then(|t| t.as_object_mut()) {
            let o = (num_m(t, "oct") + oct).clamp(-4., 4.); let s = (num_m(t, "semi") + semi).clamp(-12., 12.);
            t.insert("oct".into(), o.into()); t.insert("semi".into(), s.into());
        }
    }
    WavePatch::from_json(&j)
}
fn num(j: &Value, k: &str) -> f64 { j.get(k).and_then(|v| v.as_f64()).unwrap_or(0.) }
fn num_m(j: &serde_json::Map<String, Value>, k: &str) -> f64 { j.get(k).and_then(|v| v.as_f64()).unwrap_or(0.) }

/// The sync step: what changed in the world since the last step goes to the audio thread, ready to use. On a thread
/// every 20 ms (`start`), or called by the audio side where there are no threads.
/// Direct zero-allocation conversion of a sim `Field` to DSP `FieldParams` (matches `FieldParams::from_json(&field_out(f))`).
fn field_params_of(f: &cogs_sim::model::Field) -> FieldParams {
    let mut p = FieldParams::default();
    if let Some(m) = cogs_dsp::fields::FIELD_MODES.iter().position(|&x| x == f.mode) { p.mode = m as u8; }
    p.sync = cogs_dsp::fields::FIELD_SYNCS.iter().find(|(k, _)| *k == f.sync).map(|&(_, v)| v);
    if f.diffuse.is_finite() { p.diffuse = f.diffuse; }
    if f.level.is_finite() { p.level = f.level; }
    if f.time.is_finite() { p.time = f.time; }
    if f.fb.is_finite() { p.fb = f.fb; }
    if f.tone.is_finite() { p.tone = f.tone; }
    p.ping = f.ping != 0.0 && !f.ping.is_nan();
    if f.size.is_finite() { p.size = f.size; }
    if f.decay.is_finite() { p.decay = f.decay; }
    if f.predelay.is_finite() { p.predelay = f.predelay; }
    if f.drive.is_finite() { p.drive = f.drive; }
    if let Some(k) = cogs_dsp::fields::FIELD_DIST_KINDS.iter().position(|&x| x == f.kind) { p.kind = k as u8; }
    if f.verb_mode.is_finite() { p.verb_mode = f.verb_mode.clamp(0., 19.) as u8; }
    if f.verb_color.is_finite() { p.verb_color = f.verb_color.clamp(0., 2.) as u8; }
    p
}

/// Compare two `Deck` configs ignoring stylus positions (zero allocations).
fn deck_same_audio(a: &Deck, b: &Deck) -> bool {
    a.sample == b.sample && a.start == b.start && a.len == b.len && a.hold == b.hold && a.flip == b.flip
        && a.level == b.level && a.oct == b.oct && a.semi == b.semi && a.cues == b.cues
        && a.filter == b.filter && a.res == b.res && a.eq == b.eq && a.kill == b.kill
        && a.snap == b.snap && a.keylock == b.keylock && a.roll == b.roll
        && a.mods == b.mods && a.cue_mods == b.cue_mods
}

pub struct Sync {
    tx: Producer<Ctl>,
    dead: Consumer<Arc<CompiledPatch>>,
    dead_decks: Consumer<DeckSet>,
    vers: HashMap<u32, (u32, VoiceKind)>,
    compiled: HashMap<u32, Arc<CompiledPatch>>,
    space: Option<serde_json::Map<String, Value>>,
    climax: Option<serde_json::Map<String, Value>>,
    master: f64, bpm: f64, listen_e: f32,
    fields: HashMap<i32, FieldParams>,
    motions: HashMap<(u32, u8), (u64, f64, f64, f64, f64, f64)>,
    /// turntables: the settings sent (and the sample registry's version then), and the motion sent
    decks: HashMap<u32, (Deck, f64, u32)>,
    deck_pos: HashMap<u32, (f64, f64, f64)>,
    /// each loop's anti-alias levels, by sample and loop (kept a while, so the audio thread never frees the last one)
    mips: Vec<((usize, u64, u64), Arc<cogs_dsp::Mips>)>,
    /// each turntable reader's field sends as last sent
    deck_sends: HashMap<u32, Sends>,
    /// what did not fit in the ring last step
    backlog: std::collections::VecDeque<Ctl>,
    /// reusable scratch buffers (avoid per-tick heap allocations inside sh.world.lock())
    sc_present: Vec<u32>,
    sc_seen: Vec<(u32, u8)>,
    sc_on_deck: Vec<u32>,
    sc_sends_at: Vec<(u32, f64, f64)>,
    sc_got: Vec<cogs_sim::sim::Send>,
    sc_pending_decks: Vec<(u32, Deck, f64, u32)>,
}
impl Sync {
    fn new(tx: Producer<Ctl>, dead: Consumer<Arc<CompiledPatch>>, dead_decks: Consumer<DeckSet>) -> Self {
        Sync { tx, dead, dead_decks, vers: HashMap::new(), compiled: HashMap::new(), space: None, climax: None, master: f64::NAN, bpm: f64::NAN,
            listen_e: f32::NAN, fields: HashMap::new(), motions: HashMap::new(), decks: HashMap::new(), deck_pos: HashMap::new(), mips: Vec::new(), deck_sends: HashMap::new(), backlog: Default::default(),
            sc_present: Vec::new(), sc_seen: Vec::new(), sc_on_deck: Vec::new(), sc_sends_at: Vec::new(), sc_got: Vec::new(), sc_pending_decks: Vec::new() }
    }
    /// Forget what was sent, so the next step sends everything again (a world replaced whole, whose voices' `ver`
    /// counts start over).
    pub fn forget(&mut self) {
        self.vers.clear(); self.space = None; self.climax = None; self.master = f64::NAN; self.bpm = f64::NAN; self.listen_e = f32::NAN;
        self.fields.clear(); self.motions.clear(); self.decks.clear(); self.deck_pos.clear(); self.deck_sends.clear();
    }
    pub fn step(&mut self, sh: &Shared) {
        let Sync { tx, dead, dead_decks, vers, compiled, space, climax, master, bpm, listen_e, fields, motions, decks, deck_pos, mips, deck_sends, backlog,
            sc_present, sc_seen, sc_on_deck, sc_sends_at, sc_got, sc_pending_decks } = self;
        {
        while dead.pop().is_ok() {}
        while dead_decks.pop().is_ok() {}
        // Copy what changed under the lock; compile patches and build Mips after letting go.
        let mut voices: Vec<(u32, VoiceKind, serde_json::Map<String, Value>, f64, f64, Option<(bool, f64, f64, f64)>)> = Vec::new();
        let mut cmds: Vec<Ctl> = Vec::new();
        sc_present.clear();
        sc_seen.clear();
        sc_on_deck.clear();
        sc_sends_at.clear();
        sc_pending_decks.clear();
        let present = sc_present;
        if let Ok(w) = sh.world.lock() {
            sh.paused.store(w.clock.paused, Relaxed);
            let mut look = |id: u32, v: &cogs_sim::model::Voice, strs: Option<(bool, f64, f64, f64)>| {
                present.push(id);
                if vers.get(&id).map(|x| x.0) != Some(v.ver) || vers.get(&id).map(|x| x.1) != Some(v.kind) {
                    vers.insert(id, (v.ver, v.kind)); voices.push((id, v.kind, v.raw.clone(), v.level, v.vel_sense, strs));
                }
            };
            for p in &w.pads { look(p.id, &p.voice, None) }
            for r in &w.readers { look(r.id, &r.voice, None) }
            for p in &w.pits { look(p.id, &p.voice, None) }
            for s in &w.strings {
                present.push(s.id);
                let ver = (s.decay.to_bits() ^ s.damp.to_bits().rotate_left(7) ^ s.hard.to_bits().rotate_left(13) ^ s.level.to_bits().rotate_left(29) ^ (s.kind == "bar") as u64) as u32;
                if vers.get(&s.id).map(|x| x.0) != Some(ver) { vers.insert(s.id, (ver, VoiceKind::Synth));
                    cmds.push(Ctl::Prep(s.id, Prep::Str { bar: s.kind == "bar", decay: s.decay, damp: s.damp, hard: s.hard, level: s.level as f32, vel_sense: s.vel_sense as f32 })) }
            }
            if space.as_ref() != Some(&w.space) {
                let sp_map = w.space.clone();
                cmds.push(Ctl::Cmd(Cmd::Space(cogs_dsp::SpaceParams::from_json(&Value::Object(sp_map.clone())))));
                *space = Some(sp_map);
            }
            if climax.as_ref() != Some(&w.climax) {
                let cl_map = w.climax.clone();
                cmds.push(Ctl::Cmd(Cmd::Climax(ClimaxParams::from_json(&Value::Object(cl_map.clone())))));
                *climax = Some(cl_map);
            }
            if w.s.master != *master { *master = w.s.master; cmds.push(Ctl::Cmd(Cmd::Master { level: *master as f32 })) }
            if w.s.bpm != *bpm { *bpm = w.s.bpm; cmds.push(Ctl::Cmd(Cmd::Tempo { bpm: *bpm as f32 })) }
            for f in &w.fields {
                if f.slot < 0 { continue }
                let fp = field_params_of(f);
                if fields.get(&f.slot) != Some(&fp) {
                    cmds.push(Ctl::Cmd(Cmd::Field { slot: f.slot as u8, params: Some(fp) }));
                    fields.insert(f.slot, fp);
                }
            }
            let seen = sc_seen;
            w.motions(&mut |m| {
                // a deck's macro: each of its styluses is an audio deck of its own (stylus_id), each takes the motion
                let n_styl = match m.target { cogs_sim::Part::Deck(c) => w.cog(c).and_then(|c| c.deck()).map_or(0, |d| d.styluses.len()), _ => 1 };
                for s in 0..n_styl {
                    let k = match m.target { cogs_sim::Part::Deck(c) => (cogs_sim::stylus_id(c, s), m.slot), t => (t.id(), m.slot) };
                    seen.push(k);
                    let sig = (m.sig, m.t0, m.ph0, m.rate, m.lo, m.hi);
                    if motions.get(&k) == Some(&sig) { continue }
                    motions.insert(k, sig);
                    let mut prog = MotionProg { table: [0.; cogs_dsp::wave::MOTION_POINTS], len: 0, step: m.step, f0: m.t0, ph0: m.ph0, rate: m.rate, lo: m.lo, hi: m.hi, glide: m.glide };
                    if m.table.is_empty() { prog.table[0] = m.value as f32; prog.len = 1 } else {
                        let n = m.table.len().min(prog.table.len()); for i in 0..n { prog.table[i] = m.table[i] as f32 } prog.len = n }
                    cmds.push(if cogs_sim::stylus_of(k.0).is_some() { Ctl::DeckMotion(k.0, k.1, Some(prog)) } else { Ctl::Motion(k.0, k.1, Some(prog)) });
                }
            });
            motions.retain(|k, _| { let keep = seen.contains(k); if !keep {
                cmds.push(if cogs_sim::stylus_of(k.0).is_some() { Ctl::DeckMotion(k.0, k.1, None) } else { Ctl::Motion(k.0, k.1, None) }) } keep });
            // turntables: a sample, loop or mode changed (or a sample named was just loaded), and where the disc is
            let sv = sh.samples_ver.load(Relaxed);
            // each deck's styluses: one audio deck each (stylus_id), the same record
            let on_deck = sc_on_deck;
            let sends_at = sc_sends_at;
            for c in &w.cogs {
                let Some(dv) = c.deck() else { continue };
                let level = dv.heard_level();
                let rr = c.radius() * cogs_sim::deck::GROOVE;
                for (k, &a) in dv.styluses.iter().enumerate() {
                    let sid = cogs_sim::stylus_id(c.id, k);
                    on_deck.push(sid);
                    // the stylus's point on the groove, where its sound is sent from
                    sends_at.push((sid, c.x + a.cos() * rr, c.y + a.sin() * rr));
                    // (the styluses' place is not the record's: only DeckPos says it)
                    if decks.get(&sid).map_or(false, |(d, l, v)| *l == level && *v == sv && deck_same_audio(d, &dv)) { continue }
                    sc_pending_decks.push((sid, dv.clone(), level, sv));
                }
            }
            decks.retain(|id, _| { let keep = on_deck.contains(id); if !keep { cmds.push(Ctl::Cmd(Cmd::Deck { part: *id, set: None })); deck_pos.remove(id); deck_sends.remove(id); } keep });
            // the fields each stylus stands in (at its needle): sent when they change
            let got = sc_got;
            for &(sid, x, y) in sends_at.iter() {
                let dry = w.field_sends_at(x, y, got);
                let mut sd = Sends { dry: dry as f32, ..Sends::default() };
                for x in got.iter() { if (x.slot as usize) < sd.amt.len() { sd.amt[x.slot as usize] = x.amount } }
                if deck_sends.get(&sid) == Some(&sd) { continue }
                for x in got.iter() { cmds.push(Ctl::Cmd(Cmd::FieldHit { at: 0, slot: x.slot, q: x.q, amt: x.amount })) }
                deck_sends.insert(sid, sd);
                cmds.push(Ctl::Cmd(Cmd::DeckSends { part: sid, sends: sd }));
            }
            w.decks(&mut |m| {
                // a hand on it: the audio plays the finger's points (Render takes them), not the disc's program
                if m.held { deck_pos.remove(&m.stylus); return }
                // send only when the disc has not done what was last said: a new speed, or a jump (a hand on it, a
                // stylus moved)
                if let Some(&(t0, ph0, rate)) = deck_pos.get(&m.stylus) {
                    let said = ph0 + rate * (m.t0 - t0);
                    if (said - m.ph0).abs() < 1e-5 && (rate - m.rate).abs() < 1e-9 { return }
                }
                deck_pos.insert(m.stylus, (m.t0, m.ph0, m.rate));
                cmds.push(Ctl::DeckPos(m.stylus, Some(DeckProg { f0: m.t0, ph0: m.ph0, rate: m.rate })));
            });
        }
        // Build DeckSet + Mips OFF sh.world.lock() so heavy decimation never stalls the audio thread!
        for (sid, dv, level, sv) in sc_pending_decks.drain(..) {
            let smp = sh.samples.lock().ok().and_then(|m| m.get(&dv.sample).cloned());
            let set = smp.map(|sample| {
                let secs = sample.secs();
                let start = dv.start.min((secs - 0.02).max(0.));
                // a roll: the audio loops the slice (the disc's phase comes n times faster, deck.rs)
                let len = dv.heard_len().min(secs - start).max(0.02);
                // the loop's levels for playing fast: the loop and its seam's run-in, and a little either side
                let key = (Arc::as_ptr(&sample) as usize, start.to_bits(), len.to_bits());
                // (none past MIPS_MAX_LEN: a long loop is a song, hardly scratched fast, and costs too much memory)
                let m = if len > MIPS_MAX_LEN { None } else { Some(match mips.iter().find(|(k, _)| *k == key) {
                    Some((_, m)) => m.clone(),
                    None => {
                        let m = Arc::new(cogs_dsp::Mips::build(&sample, start - 0.05 * len - 0.01, start + len + 0.05));
                        mips.push((key, m.clone()));
                        // the oldest go first, past the budget (seconds of loop kept); never the one just made
                        while mips.len() > 1 && mips.iter().map(|(_, m)| m.to - m.from).sum::<f64>() > MIPS_BUDGET { mips.remove(0); }
                        m
                    }
                }) };
                // keylocked: the sample's attacks, found as it loaded (keylock keeps them crisp)
                let ons = if dv.keylock { sh.onsets.lock().ok().and_then(|m| m.get(&dv.sample).cloned()) } else { None };
                DeckSet { start, len, hold: dv.hold, level: level as f32, pan: 0., pitch: dv.heard_pitch() as f32, sample, mips: m,
                    filter: dv.heard_filter() as f32, res: dv.heard_res() as f32, eq: dv.eq_gains().map(|g| g as f32), keylock: dv.keylock, onsets: ons, md: deck_mod(&dv) }
            });
            cmds.push(Ctl::Cmd(Cmd::Deck { part: sid, set }));
            decks.insert(sid, (dv, level, sv));
        }
        if let Ok(l) = sh.listen.lock() { if l.e != *listen_e { *listen_e = l.e; cmds.push(Ctl::Cmd(Cmd::Listen { e: l.e })) } }
        let gone: Vec<u32> = vers.keys().copied().filter(|id| !present.contains(id)).collect();
        for id in gone { vers.remove(&id); compiled.remove(&id); cmds.push(Ctl::Remove(id)) }
        for (id, kind, raw, level, vs, _) in voices {
            let (level, vel_sense) = (level as f32, vs as f32);
            let j = Value::Object(raw.clone());
            match kind {
                VoiceKind::Wave => {
                    let p = wave_patch(&raw);
                    let cp = Arc::new(CompiledPatch::compile(&p, compiled.get(&id).map(|a| &**a)));
                    compiled.insert(id, cp.clone());
                    cmds.push(Ctl::Patch(id, cp)); cmds.push(Ctl::Prep(id, Prep::Wave { level, vel_sense }));
                }
                VoiceKind::Synth => cmds.push(Ctl::Prep(id, Prep::Modal { voice: ModalVoice::from_json(&j), level, vel_sense })),
                _ => if let Some(d) = DrumVoice::from_json(&j) { cmds.push(Ctl::Prep(id, Prep::Drum { voice: d, level, vel_sense })) },
            }
        }
        backlog.extend(cmds);
        while let Some(c) = backlog.pop_front() {
            if let Err(rtrb::PushError::Full(back)) = tx.push(c) { backlog.push_front(back); break }
        }
        }
    }
}

impl Render {
    fn sends(e: &Event) -> Sends {
        let mut s = Sends { dry: e.dry as f32, tap: e.part.id(), ..Sends::default() };
        for x in e.sends() { if (x.slot as usize) < s.amt.len() { s.amt[x.slot as usize] = x.amount } }
        s
    }

    fn play(&mut self, e: &Event, at: u64) {
        let Some(prep) = self.parts.get(&e.part.id()).copied() else { return };
        let (pan, gain, dark) = self.listen.heard(e.x, e.y);
        let amp = (e.amp as f32) * gain;
        let sends = Self::sends(e);
        for x in e.sends() { self.engine.command(Cmd::FieldHit { at, slot: x.slot, q: x.q, amt: x.amount }) }
        match prep {
            Prep::Wave { .. } => self.engine.command(Cmd::Note { at, part: e.part.id(), key: e.key, midi: e.midi as f32, amp, vel: e.vel as f32, pan, hold: e.hold as f32, dark, sends }),
            Prep::Modal { voice, .. } => self.engine.command(Cmd::Modal { at, key: e.key, voice, midi: e.midi as f32, amp, pan, x: e.vel as f32, hold: e.hold as f32, dark, sends }),
            Prep::Drum { voice, .. } => self.engine.command(Cmd::Drum { at, voice, amp, pan, dark, sends }),
            Prep::Str { bar, decay, damp, hard, .. } => self.engine.command(Cmd::Strike(pluck(at, e.key, e.midi, e.u, amp as f64, pan as f64, e.vel, dark as f64, bar, decay, damp, hard, sends))),
        }
    }

    /// The part the keyboard plays now.
    fn midi_target(&self) -> Option<(u32, Prep)> {
        let id = self.sh.midi_part.load(Relaxed);
        if id != 0 { if let Some(p) = self.parts.get(&id) { return Some((id, *p)) } }
        // nothing chosen: the lowest-numbered synth part
        self.parts.iter().filter(|(_, p)| matches!(p, Prep::Wave { .. })).min_by_key(|(id, _)| **id).map(|(id, p)| (*id, *p))
    }

    fn key_on(&mut self, note: u8, vel: u8, at: u64) {
        self.key_off(note, at, true);
        let Some((id, prep)) = self.midi_target() else { return };
        let vx = vel as f64 / 127.;
        let g = |level: f32, vs: f32| level as f64 * (1. - vs as f64 + vs as f64 * vx.powf(self.velcurve));
        let key = MIDI_KEY + id * 128 + note as u32;
        let s = Sends { tap: id, ..Sends::default() };
        match prep {
            Prep::Wave { level, vel_sense } => self.engine.command(Cmd::Note { at, part: id, key, midi: note as f32, amp: g(level, vel_sense) as f32, vel: vx as f32, pan: 0., hold: 0., dark: 0., sends: s }),
            Prep::Modal { voice, level, vel_sense } => self.engine.command(Cmd::Modal { at, key, voice, midi: note as f32, amp: g(level, vel_sense) as f32, pan: 0., x: vx as f32, hold: 30., dark: 0., sends: s }),
            Prep::Drum { voice, level, vel_sense } => self.engine.command(Cmd::Drum { at, voice, amp: g(level, vel_sense) as f32, pan: 0., dark: 0., sends: s }),
            Prep::Str { bar, decay, damp, hard, level, vel_sense } => self.engine.command(Cmd::Strike(pluck(at, key, note as f64, 0.3, g(level, vel_sense), 0., vx, 0., bar, decay, damp, hard, s))),
        }
        self.held[note as usize] = key;
        if self.sh.recording.load(Relaxed) { let _ = self.rec.push(RecEv { on: true, note, vel, at: self.t_now }); }
        let m = &self.sh.meters; m.notes.fetch_add(1, Relaxed); m.last_note.store(note as u32, Relaxed);
    }
    /// stage.js sound(): now, at a middling velocity, its own part's voice; a short note for the synths.
    fn audition(&mut self, part: u32, midi: f32, key: u32, at: u64) {
        let target = if part != 0 { self.parts.get(&part).map(|p| (part, *p)) } else { None }.or_else(|| self.midi_target());
        let Some((id, prep)) = target else { return };
        let s = Sends { tap: id, ..Sends::default() };
        match prep {
            Prep::Wave { level, .. } => { self.engine.command(Cmd::Note { at, part: id, key, midi, amp: 0.85 * level, vel: 0.7, pan: 0., hold: 0.3, dark: 0., sends: s }) }
            Prep::Modal { voice, level, .. } => self.engine.command(Cmd::Modal { at, key, voice, midi, amp: 0.85 * level, pan: 0., x: 0.7, hold: 0., dark: 0., sends: s }),
            Prep::Drum { voice, level, .. } => self.engine.command(Cmd::Drum { at, voice, amp: 0.85 * level, pan: 0., dark: 0., sends: s }),
            Prep::Str { bar, decay, damp, hard, level, .. } => self.engine.command(Cmd::Strike(pluck(at, key, midi as f64, 0.3, 0.85 * level as f64, 0., 0.7, 0., bar, decay, damp, hard, s))),
        }
    }
    fn key_off(&mut self, note: u8, at: u64, now: bool) {
        let k = self.held[note as usize]; if k == 0 { return }
        if self.sustain && !now { self.sustained[note as usize] = true; return }
        self.held[note as usize] = 0; self.sustained[note as usize] = false;
        self.engine.command(Cmd::Off { at, key: k });
        if self.sh.recording.load(Relaxed) { let _ = self.rec.push(RecEv { on: false, note, vel: 0, at: self.t_now }); }
    }

    /// Voices sounding now, every kind.
    pub fn voices(&self) -> usize { let s = self.engine.stats(); s.wave_voices + s.modal_voices + s.drum_voices }

    /// Run the machine this many frames ahead of the sound. Its notes are handed to the engine for their exact future
    /// frames, so they do not sound any earlier or later for it; but when the UI holds the world for less than this, no
    /// note is late. The price is that an edit reaches the sound this much later. Keys played live are not affected.
    pub fn set_lookahead(&mut self, frames: u64) { self.sh.lookahead.store(frames, Relaxed) }

    pub fn block(&mut self, l: &mut [f32], r: &mut [f32], latency: f64) {
        let n = l.len();
        let f0 = self.engine.frame();
        // what is sounding as this block starts, on the machine's clock
        self.t_now = self.sim_at_horizon + (f0 as f64 - self.horizon as f64) / self.sr;
        while let Ok(c) = self.ctl.pop() {
            match c {
                Ctl::Patch(id, p) => self.engine.command(Cmd::Patch { part: id, patch: p }),
                Ctl::Prep(id, p) => { self.parts.insert(id, p); }
                Ctl::Remove(id) => { self.parts.remove(&id); self.engine.command(Cmd::RemovePart { part: id }) }
                Ctl::Cmd(c) => self.engine.command(c),
                Ctl::Motion(part, slot, prog) => {
                    // its start, in sim seconds, as a frame: `sim_at_horizon` tracks `world.clock.sim_t` at `horizon`
                    let t_h = self.sim_at_horizon;
                    let h = self.horizon.max(f0) as f64;
                    let prog = prog.map(|mut p| { p.f0 = h + (p.f0 - t_h) * self.sr; p });
                    self.engine.command(Cmd::Motion { part, slot, prog })
                }
                Ctl::DeckMotion(part, slot, prog) => {
                    let t_h = self.sim_at_horizon;
                    let h = self.horizon.max(f0) as f64;
                    let prog = prog.map(|mut p| { p.f0 = h + (p.f0 - t_h) * self.sr; p });
                    self.engine.command(Cmd::DeckMotion { part, slot, prog })
                }
                Ctl::DeckPos(part, prog) => {
                    let t_h = self.sim_at_horizon;
                    let h = self.horizon.max(f0) as f64;
                    let prog = prog.map(|mut p| { p.f0 = h + (p.f0 - t_h) * self.sr; p });
                    self.engine.command(Cmd::DeckPos { part, prog })
                }
            }
        }
        let watch = self.sh.meters.watch.load(Relaxed);
        if watch != self.watching {
            self.watching = watch;
            self.engine.command(Cmd::Watch { part: watch.checked_sub(1) });
        }
        if let Ok(l) = self.sh.listen.try_lock() { self.listen = *l }
        self.velcurve = f32::from_bits(self.sh.velcurve.load(Relaxed)) as f64;
        while let Ok(m) = self.midi.pop() {
            match m {
                Midi::On { note, vel } => self.key_on(note, vel, f0),
                Midi::Off { note } => self.key_off(note, f0, false),
                Midi::Cc { cc: 64, value } => { self.sustain = value >= 64; if !self.sustain { for i in 0..128 { if self.sustained[i] { self.key_off(i as u8, f0, true) } } } }
                Midi::Cc { cc: 120 | 123, .. } => { for i in 0..128 { self.key_off(i as u8, f0, true) } }
                Midi::Audition { part, midi, key } => self.audition(part, midi, key, f0),
                Midi::Release { key } => self.engine.command(Cmd::Off { at: f0, key }),
                Midi::Panic => { self.held = [0; 128]; self.sustained = [false; 128]; self.engine.command(Cmd::Panic) }
                _ => {}
            }
        }
        // The machine: advance to the lookahead past this block; each sound lands on its own frame. A block that finds
        // the world locked just leaves more to do next time, and with lookahead to spare nothing is late.
        let dt = n as f64 / self.sr;
        let end = f0 + n as u64;
        let want = end + self.sh.lookahead.load(Relaxed);
        let pending = match self.sh.world.try_lock() {
            Ok(mut w) => {
                // fingers on decks: each place as the frame it is to be heard at, the world's time now sitting on the horizon
                let h_f = self.horizon.max(f0) as f64;
                let t_h = w.clock.sim_t;
                for p in w.touches.drain(..) {
                    self.engine.command(Cmd::DeckTouch { part: p.stylus, f: (h_f + (p.t - t_h) * self.sr).max(f0 as f64), ph: p.ph, release: p.release });
                }
                if !w.clock.paused {
                    self.sh.paused.store(false, Relaxed);
                    let t0 = w.clock.sim_t;
                    let frames = want.saturating_sub(self.horizon);
                    let t1 = t0 + frames as f64 / self.sr;
                    // collect into a fixed scratch to keep the borrow of `w` apart from `self.engine`
                    let mut buf = std::mem::take(&mut SCRATCH.with(|s| s.take()));
                    if frames > 0 { w.advance(t1, &mut |e: Event| buf.push(e)) }
                    self.sim_at_horizon = w.clock.sim_t;
                    let ahead = want.max(self.horizon) - end;
                    w.clock.ahead = ahead as f64 / self.sr;
                    let heard = (w.clock.sim_t - ahead as f64 / self.sr - latency - dt).max(0.);
                    self.sh.meters.heard.store(heard.to_bits(), Relaxed);
                    Some((buf, t0, t1, frames))
                } else {
                    let h = w.clock.view;
                    self.sim_at_horizon = w.clock.sim_t;
                    self.horizon = self.horizon.max(want);
                    w.clock.ahead = self.horizon.saturating_sub(end) as f64 / self.sr;
                    self.sh.paused.store(true, Relaxed);
                    self.sh.meters.heard.store(h.to_bits(), Relaxed);
                    None
                }
            }
            Err(_) => {
                let m = &self.sh.meters;
                m.lock_misses.fetch_add(1, Relaxed);
                m.owed_max_us.fetch_max((want.saturating_sub(self.horizon) as f64 / self.sr * 1e6) as u32, Relaxed);
                None
            }
        };
        if let Some((mut buf, t0, t1, frames)) = pending {
            let span = t1 - t0;
            let h = self.horizon;
            for e in buf.drain(..) {
                let frac = if span > 0. { ((e.t - t0) / span).clamp(0., 1.) } else { 0. };
                let at = h + (frac * (frames.max(1) - 1) as f64).round() as u64;
                if at < f0 { self.sh.meters.late_notes.fetch_add(1, Relaxed); }
                self.play(&e, at.max(f0));
                self.sh.meters.events.fetch_add(1, Relaxed);
            }
            SCRATCH.with(|s| s.set(buf));
            self.horizon = self.horizon.max(want);
        }
        self.engine.process(l, r);
        // a sound gone to NaN or infinity would stay silent (or worse) from then on: silence it, stop every voice, count it
        if l.iter().chain(r.iter()).any(|v| !v.is_finite()) {
            for v in l.iter_mut().chain(r.iter_mut()) { if !v.is_finite() { *v = 0. } }
            self.engine.command(Cmd::Panic);
            self.sh.meters.bad_blocks.fetch_add(1, Relaxed);
        }
        for p in self.engine.retired() { let _ = self.dead.push(p); }
        // send retired deck sets (Sample + Mips + Onsets) off the audio thread to be dropped by Sync::step
        for d in self.engine.retired_decks() { let _ = self.dead_decks.push(d); }
        let mut seen = [(0u16, 0f64); MOD_SLOTS];
        let k = if self.watching != 0 { self.engine.watched(&mut seen) } else { 0 };
        let m = &self.sh.meters;
        for (slot, (d, x)) in m.mods.iter().zip(&seen[..k]) { slot.store((*d as u32) << 16 | (x.clamp(0., 1.) * 65535.) as u32, Relaxed) }
        m.mod_n.store(k as u32, Relaxed);
        m.mod_part.store(self.watching, Relaxed);
        self.sh.meters.block.store(n as u32, Relaxed);
        self.sh.meters.blocks.fetch_add(1, Relaxed);
        self.sh.meters.peak_milli.store((self.engine.peak() * 1000.) as u32, Relaxed);
        // tap spectrum analysis runs off the audio thread in Meters::glow_into
    }
}

thread_local! { static SCRATCH: std::cell::Cell<Vec<Event>> = std::cell::Cell::new(Vec::with_capacity(4096)); }

/// pluckSound: a string's modal strike, its partials weighted by where along it the arm caught it.
#[allow(clippy::too_many_arguments)]
fn pluck(at: u64, key: u32, midi: f64, u: f64, amp: f64, pan: f64, vx: f64, dark: f64, bar: bool, decay: f64, damp: f64, hard: f64, sends: Sends) -> Strike {
    const BAR: [f64; 5] = [1., 2.756, 5.404, 8.933, 13.34];
    let tune = |r: f64| if (r - r.round()).abs() < 0.02 { (r + 0.5).floor() } else { 2f64.powf(((12. * r.log2()) + 0.5).floor() / 12.) };
    let f0 = 440. * 2f64.powf((midi - 69.) / 12.);
    let mut s = Strike { at, key, amp: amp * 0.3, contact: ((0.0016 - 0.0014 * hard) * vx.max(0.02).powf(-0.35)).clamp(0.00012, 0.004), attack: 0., pan, n: 5,
        f: [0.; cogs_dsp::modal::MAXM], g: [0.; cogs_dsp::modal::MAXM], t: [0.; cogs_dsp::modal::MAXM], sends };
    for k in 0..5 {
        let r = if bar { tune(BAR[k]) } else { (k + 1) as f64 };
        s.f[k] = f0 * r; s.g[k] = ((k + 1) as f64 * std::f64::consts::PI * u).sin().abs() / (k + 1) as f64 * (-dark * k as f64).exp(); s.t[k] = decay * r.powf(-damp);
    }
    s
}
