//! The web build's two halves and what they say to each other. The page has no threads it can share memory with
//! (no SharedArrayBuffer without COOP/COEP headers, which static hosts do not send), so the machine lives twice:
//!
//! - The audio worklet owns the World and the Engine (`AudioSide`): play.rs's Render advances the world per 128-frame
//!   quantum and plays what it does, as on Android; its Sync step runs every 8 quanta.
//! - The UI keeps its own World, the one the stage edits and draws. It advances it to the heard time itself, its
//!   sounds thrown away, so gears, pins and flashes are drawn from the same deterministic machine. Whenever the world
//!   changes (an edit, a drag, play or pause), it sends the whole save with its clock: the worklet lays it over its
//!   own (`World::reload`, every cog keeping its turns, live balls kept), sets the clock back to the UI's time and
//!   steps forward silently to where it was, so nothing already played sounds again and nothing is skipped.
//! - The worklet posts back, every 8 quanta, its sim time and the context time that sim time will be played at (the
//!   UI's heard time is that, less how far ahead of the speaker the audio runs), note counts and the peak; and the
//!   balls (which only the worklet's world can know: they are chaotic), which the UI lays over its own.
//!
//! Messages are JSON text both ways. UI → worklet: `{"type":"world","t":sim_t,"paused":b,"at_start":b,"turns":[[cog,n],..],
//! "skips":[[cog,ring,a,until],..],"world":{save}}`,
//! `{"type":"midi","d":[status,d1,d2]}`, `{"type":"audition","part":id,"midi":m,"key":k}`, `{"type":"part","id":id}`
//! (what the keyboard plays), `{"type":"listen","vx","vy","zoom","w","h","e"}` (the camera, for pan and distance).
//! Worklet → UI: `{"type":"state","t","ct","paused","notes","events","peak","voices","balls":[[pit,ball,x,y,vx,vy,flash,
//! [t,x,y,...]],...],"pits":[[pit,flash,hits],...],"rec":[[on,note,vel,at],...]}`. While the UI records (`{"type":"rec","on":b}`)
//! the worklet stamps every key with the sim time heard with it, as play.rs does, and the UI writes them onto its
//! plate with rec::Rec, then sends the world back. `{"type":"release","key":k}` lets go of an audition.
//! `{"type":"watch","part":id}` (no part: stop) asks for the modulated knobs of the patch open in the editor: the state
//! then carries `"mods":[knob,position,...]` while a note of it sounds.
use crate::midi;
use crate::play::{self, Listen, Render, Shared, Sync};
use cogs_sim::World;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{atomic::Ordering::Relaxed, Arc};

pub const QUANTUM: usize = 128;
/// A pin's `skip` of infinity, in JSON.
const SKIP_FOREVER: f64 = 1e300;

/// The worklet's side: the machine and the sound.
pub struct AudioSide {
    pub sh: Arc<Shared>,
    render: Render,
    sync: Sync,
    sr: f64,
    quanta: u64,
    pub l: [f32; QUANTUM],
    pub r: [f32; QUANTUM],
    out: String,
    peak: f32,
    /// keys heard while recording, stamped with their sim time, for the next state message
    rec: Vec<crate::play::RecEv>,
    /// reusable scratch buffer for watched knob modulations (zero RT allocation)
    mods_buf: Vec<(u16, f32)>,
    /// the glow analysis last posted (meters.glow_seq)
    glow_seq: u32,
}

impl AudioSide {
    /// Slow (wavetables, buffers): the worklet makes it once, in its constructor.
    pub fn new(sr: f32) -> Self {
        let mut w = World::new();
        w.set_paused(true);
        let (sh, render, sync) = play::parts(w, sr);
        AudioSide { sh, render, sync, sr: sr as f64, quanta: 0, l: [0.; QUANTUM], r: [0.; QUANTUM], out: String::with_capacity(1 << 16), peak: 0., rec: Vec::with_capacity(256), mods_buf: Vec::with_capacity(64), glow_seq: 0 }
    }

    /// One message from the UI.
    pub fn message(&mut self, text: &str) {
        let Ok(m) = serde_json::from_str::<Value>(text) else { return };
        let f = |k: &str| m.get(k).and_then(|v| v.as_f64()).unwrap_or(0.);
        match m.get("type").and_then(|v| v.as_str()).unwrap_or("") {
            // a turntable's sample no deck names any more
            "unsample" => if let (Some(n), Ok(mut m)) = (m.get("name").and_then(|v| v.as_str()), self.sh.samples.lock()) { m.remove(n); },
            "world" => {
                if let Some(j) = m.get("world") {
                    let turns: Vec<(u32, f64)> = m.get("turns").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|p| Some((p.get(0)?.as_u64()? as u32, p.get(1)?.as_f64()?))).collect()).unwrap_or_default();
                    let skips: Vec<[f64; 4]> = m.get("skips").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?, p.get(2)?.as_f64()?, p.get(3)?.as_f64()?])).collect()).unwrap_or_default();
                    self.apply_world(j, &turns, &skips, f("t"), m["paused"].as_bool().unwrap_or(false), m["at_start"].as_bool().unwrap_or(false));
                }
            }
            "midi" => {
                let d: Vec<u8> = m.get("d").and_then(|v| v.as_array()).map(|a| a.iter().map(|x| x.as_u64().unwrap_or(0) as u8).collect()).unwrap_or_default();
                if let Some(e) = midi::decode(*d.first().unwrap_or(&0), *d.get(1).unwrap_or(&0), *d.get(2).unwrap_or(&0)) { self.sh.midi(e) }
            }
            "release" => self.sh.midi(midi::Midi::Release { key: f("key") as u32 }),
            "rec" => self.sh.recording.store(m.get("on").and_then(|v| v.as_bool()).unwrap_or(false), Relaxed),
            "audition" => self.sh.midi(midi::Midi::Audition { part: f("part") as u32, midi: f("midi") as f32, key: f("key") as u32 }),
            "part" => self.sh.midi_part.store(f("id") as u32, Relaxed),
            "watch" => self.sh.meters.set_watch(m.get("part").and_then(|v| v.as_u64()).map(|p| p as u32)),
            "listen" => {
                if let Ok(mut l) = self.sh.listen.lock() { *l = Listen { vx: f("vx"), vy: f("vy"), zoom: f("zoom").max(1e-3), w: f("w").max(1.), h: f("h").max(1.), e: f("e") as f32 } }
            }
            _ => {}
        }
    }

    /// The UI's world, laid over this one at the UI's clock, then stepped silently back up to where this one was.
    fn apply_world(&mut self, j: &Value, turns: &[(u32, f64)], skips: &[[f64; 4]], t: f64, paused: bool, at_start: bool) {
        let Ok(mut w) = self.sh.world.lock() else { return };
        let fresh = w.cogs.is_empty() && w.pads.is_empty() && w.readers.is_empty();
        // how far ahead of the UI this world runs (what is queued for the speaker)
        let lead = if !w.clock.paused && !fresh { (w.clock.sim_t - t).clamp(0., 0.5) } else { 0. };
        // a voice keeps its version where its patch is unchanged, so only what changed is compiled again
        let mut old: HashMap<u32, (Value, u32)> = HashMap::new();
        for p in &w.pads { old.insert(p.id, (Value::Object(p.voice.raw.clone()), p.voice.ver)); }
        for r in &w.readers { old.insert(r.id, (Value::Object(r.voice.raw.clone()), r.voice.ver)); }
        for p in &w.pits { old.insert(p.id, (Value::Object(p.voice.raw.clone()), p.voice.ver)); }
        let live: Vec<((u32, u32), cogs_sim::Ball)> = w.pits.iter().flat_map(|p| p.balls.iter().map(move |b| ((p.id, b.id), b.clone()))).collect();
        let frames: HashMap<u32, (f64, f64, f64)> = w.pits.iter().map(|p| (p.id, (p.x, p.y, p.w))).collect();
        if w.reload(j).is_err() { return }
        let fix = |id: u32, v: &mut cogs_sim::model::Voice| {
            if let Some((raw, ver)) = old.get(&id) { v.ver = if *raw == Value::Object(v.raw.clone()) { *ver } else { ver.wrapping_add(1) } }
        };
        for p in &mut w.pads { fix(p.id, &mut p.voice) }
        for r in &mut w.readers { fix(r.id, &mut r.voice) }
        for p in &mut w.pits { fix(p.id, &mut p.voice) }
        // the plates' turn counts as the UI has them at its time (a chance pin hashes its turn: one counted twice
        // across the wrap would play a different pattern)
        for c in &mut w.cogs { if let Some(&(_, n)) = turns.iter().find(|x| x.0 == c.id) { c.turns = n } }
        // pins that must not sound yet (a key still held on one): the save does not carry that
        for s in skips {
            let Some(tr) = w.cog_mut(s[0] as u32).and_then(|c| c.track.as_mut()) else { continue };
            if let Some(d) = tr.dots.iter_mut().find(|d| d.ring == s[1] && (d.a - s[2]).abs() < 1e-9) { d.skip = if s[3] >= SKIP_FOREVER { f64::INFINITY } else { s[3] } }
        }
        w.clock.sim_t = t;
        w.clock.view = t;
        w.set_paused(paused);
        w.clock.at_start = at_start;
        self.sh.velcurve.store((w.s.vel_curve as f32).to_bits(), Relaxed);
        if !paused && lead > 0. { w.advance(t + lead, &mut |_| {}); }
        // the balls as they were here, at this world's own time (they are chaotic: only this side knows them)
        if !fresh {
            // where they fly is this side's; which note each is, and the sphere around it, are the edit's
            for p in &mut w.pits {
                let to = (p.x, p.y, p.w);
                let from = frames.get(&p.id).copied().unwrap_or(to);
                for b in &mut p.balls {
                    let Some((_, l)) = live.iter().find(|x| x.0 == (p.id, b.id)) else { continue };
                    let (note, r) = (b.note, b.r);
                    *b = l.clone();
                    (b.note, b.r) = (note, r);
                    b.reframe(from, to);
                }
            }
        }
        drop(w);
        // a new part should be ready before its first note
        self.sync.step(&self.sh);
    }

    /// Render one quantum into `l`/`r`. `ct` is the context time at its start (the worklet's currentTime).
    pub fn block(&mut self, ct: f64) {
        self.render.block(&mut self.l, &mut self.r, 0.);
        self.quanta += 1;
        if let Ok(mut c) = self.sh.rec.try_lock() { while let Ok(e) = c.pop() { if self.rec.len() < self.rec.capacity() { self.rec.push(e) } } }
        for i in 0..QUANTUM { self.peak = self.peak.max(self.l[i].abs()).max(self.r[i].abs()); }
        // Stagger ALL RT-thread periodic work across the 16-quantum cycle so no single quantum spikes:
        //   q & 15 == 1, 5, 9, 13        -> incremental tap chunk ingest (4 blocks at a time)
        //   q & 15 == 2                  -> begin tap frame (RMS levels + queue active slots)
        //   q & 15 == 3, 6, 7, 10, 11, 14, 15 -> run up to 2 tap FFTs per quantum (covers 14 taps cleanly)
        //   q & 15 == 4, 12              -> sync.step (control/patch/motion updates)
        //   q & 15 == 8                  -> post state + ball positions/trails (~23.4 Hz)
        //   q & 15 == 0                  -> post state + already-finished FFT glow taps (~23.4 Hz)
        match self.quanta & 15 {
            1 | 5 | 9 | 13 => self.sh.meters.glow_ingest(),
            2 => self.sh.meters.glow_begin(),
            3 | 6 | 7 | 10 | 11 | 14 | 15 => self.sh.meters.glow_step(2),
            4 | 12 => self.sync.step(&self.sh),
            8 => self.post(ct + QUANTUM as f64 / self.sr, false, true),
            0 => self.post(ct + QUANTUM as f64 / self.sr, true, false),
            _ => {}
        }
    }

    /// The state message due after the last quantum, if any (taken).
    pub fn outbox(&mut self) -> Option<&str> { if self.out.is_empty() { None } else { Some(&self.out) } }
    pub fn clear_outbox(&mut self) { self.out.clear(); }

    fn post(&mut self, ct_end: f64, with_taps: bool, with_balls: bool) {
        use std::fmt::Write;
        let Ok(mut w) = self.sh.world.try_lock() else { return };
        // Keep the worklet's `clock.view` tracking slightly behind `sim_t` so `pit.rs` automatically prunes
        // stale ball trail points instead of letting every ball's trail grow to the 240-point cap forever.
        if !w.clock.paused {
            w.clock.view = w.clock.view.max(w.clock.sim_t - 0.18);
        }
        let m = &self.sh.meters;
        self.out.clear();
        let _ = write!(self.out, r#"{{"type":"state","t":{:.6},"ct":{:.6},"paused":{},"notes":{},"events":{},"peak":{:.4},"voices":{}"#, w.clock.sim_t, ct_end, w.clock.paused,
            m.notes.load(Relaxed), m.events.load(Relaxed), self.peak, self.render.voices());
        self.peak = 0.;
        if let Some(part) = m.watch.load(Relaxed).checked_sub(1) {
            self.mods_buf.clear();
            m.watched(part, &mut self.mods_buf);
            if !self.mods_buf.is_empty() {
                self.out.push_str(r#","mods":["#);
                for (i, (d, x)) in self.mods_buf.iter().enumerate() { let _ = write!(self.out, "{}{},{:.4}", if i > 0 { "," } else { "" }, d, x); }
                self.out.push(']');
            }
        }
        if !self.rec.is_empty() {
            self.out.push_str(r#","rec":["#);
            for (i, e) in self.rec.iter().enumerate() { let _ = write!(self.out, "{}[{},{},{},{}]", if i > 0 { "," } else { "" }, e.on as u8, e.note, e.vel, e.at); }
            self.out.push(']');
            self.rec.clear();
        }
        // each sounding part's spectrum, paced incrementally over the 16-quantum cycle (~23.4 Hz; glow.rs smooths every frame)
        if with_taps {
            let mut g = crate::glow::Spectra::default();
            m.glow_take(&mut g);
            if g.seq != self.glow_seq {
                self.glow_seq = g.seq;
                let _ = write!(self.out, r#","gseq":{},"taps":["#, g.seq);
                let mut wrote_tap = false;
                for t in &g.taps {
                    let lvl = (t.level * 255.) as u8;
                    if lvl == 0 { continue; }
                    if wrote_tap { self.out.push(','); }
                    wrote_tap = true;
                    let _ = write!(self.out, "[{},{}", t.id, lvl);
                    for b in t.bands { let _ = write!(self.out, ",{}", (b * 255.).round() as u8); }
                    self.out.push(']');
                }
                self.out.push(']');
            }
        }
        // the balls, on the alternate 16-quantum slot: only the recent ~0.28 s window needed for heard-time
        // interpolation, decimated to >=24 ms spacing (~12 points max/ball) with compact precision.
        if with_balls && !w.pits.is_empty() {
            let write_flash = |out: &mut String, x: f64| {
                if x.is_finite() { let _ = write!(out, "{x:.3}"); } else { out.push_str("-1e9"); }
            };
            let min_t = w.clock.sim_t - 0.28;
            self.out.push_str(r#","balls":["#);
            let mut first = true;
            for p in &w.pits { for b in &p.balls {
                if !first { self.out.push(',') } first = false;
                let _ = write!(self.out, "[{},{},{:.1},{:.1},{:.1},{:.1},", p.id, b.id, b.x, b.y, b.vx, b.vy);
                write_flash(&mut self.out, b.flash);
                self.out.push_str(",[");
                let tr = &b.trail;
                let n = tr.len();
                let mut last_t = f64::NEG_INFINITY;
                let mut wrote = 0usize;
                for (i, s) in tr.iter().enumerate() {
                    let is_last = i + 1 == n;
                    if !is_last && s[0] < min_t { continue; }
                    if wrote == 0 || is_last || s[0] - last_t >= 0.024 {
                        if wrote > 0 { self.out.push(','); }
                        let _ = write!(self.out, "{:.3},{:.1},{:.1}", s[0], s[1], s[2]);
                        last_t = s[0];
                        wrote += 1;
                    }
                }
                self.out.push_str("]]");
            } }
            self.out.push_str(r#"],"pits":["#);
            for (i, p) in w.pits.iter().enumerate() {
                if i > 0 { self.out.push(','); }
                let _ = write!(self.out, "[{},", p.id);
                write_flash(&mut self.out, p.flash);
                let _ = write!(self.out, ",{}]", p.hits);
            }
            self.out.push(']');
        }
        self.out.push('}');
    }
}

/// Pre-parsed ball & pit snapshot from a worklet state message (avoids JSON traversal every frame).
#[derive(Default)]
pub struct BallsSnap {
    balls: Vec<(u32, u32, f64, f64, f64, f64, f64, Vec<[f64; 3]>)>,
    pits: Vec<(u32, f64, u32)>,
}

impl BallsSnap {
    pub fn parse(state: &Value) -> Self {
        let mut snap = BallsSnap::default();
        if let Some(bs) = state.get("balls").and_then(|v| v.as_array()) {
            snap.balls.reserve(bs.len());
            for b in bs {
                let Some(a) = b.as_array() else { continue };
                let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.);
                let fl = n(6);
                let flash = if fl <= -1e8 { f64::NEG_INFINITY } else { fl };
                let mut trail = Vec::new();
                if let Some(tr) = a.get(7).and_then(|v| v.as_array()) {
                    trail.reserve(tr.len() / 3);
                    for c in tr.chunks_exact(3) {
                        trail.push([c[0].as_f64().unwrap_or(0.), c[1].as_f64().unwrap_or(0.), c[2].as_f64().unwrap_or(0.)]);
                    }
                }
                snap.balls.push((n(0) as u32, n(1) as u32, n(2), n(3), n(4), n(5), flash, trail));
            }
        }
        if let Some(ps) = state.get("pits").and_then(|v| v.as_array()) {
            snap.pits.reserve(ps.len());
            for q in ps {
                let Some(a) = q.as_array() else { continue };
                let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.);
                let fl = n(1);
                let flash = if fl <= -1e8 { f64::NEG_INFINITY } else { fl };
                snap.pits.push((n(0) as u32, flash, n(2) as u32));
            }
        }
        snap
    }

    pub fn apply(&self, w: &mut World) {
        for &(pid, bid, x, y, vx, vy, flash, ref trail) in &self.balls {
            let Some(p) = w.pits.iter_mut().find(|p| p.id == pid) else { continue };
            let Some(ball) = p.balls.iter_mut().find(|x| x.id == bid) else { continue };
            ball.x = x; ball.y = y; ball.vx = vx; ball.vy = vy; ball.flash = flash;
            ball.trail.clear();
            ball.trail.extend(trail.iter().copied());
        }
        for &(pid, flash, hits) in &self.pits {
            if let Some(p) = w.pits.iter_mut().find(|p| p.id == pid) {
                p.flash = flash;
                p.hits = hits;
            }
        }
    }
}

/// The UI's side of a state message: lay the worklet's balls over the UI's own world.
pub fn apply_balls(w: &mut World, state: &Value) {
    if let Some(bs) = state.get("balls").and_then(|v| v.as_array()) {
        for b in bs {
            let Some(a) = b.as_array() else { continue };
            let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.);
            let (pid, bid) = (n(0) as u32, n(1) as u32);
            let Some(p) = w.pits.iter_mut().find(|p| p.id == pid) else { continue };
            let Some(ball) = p.balls.iter_mut().find(|x| x.id == bid) else { continue };
            ball.x = n(2); ball.y = n(3); ball.vx = n(4); ball.vy = n(5);
            let fl = n(6); ball.flash = if fl <= -1e8 { f64::NEG_INFINITY } else { fl };
            if let Some(tr) = a.get(7).and_then(|v| v.as_array()) {
                ball.trail.clear();
                for c in tr.chunks(3) { if c.len() == 3 { ball.trail.push_back([c[0].as_f64().unwrap_or(0.), c[1].as_f64().unwrap_or(0.), c[2].as_f64().unwrap_or(0.)]) } }
            }
        }
    }
    if let Some(ps) = state.get("pits").and_then(|v| v.as_array()) {
        for q in ps {
            let Some(a) = q.as_array() else { continue };
            let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.);
            if let Some(p) = w.pits.iter_mut().find(|p| p.id == n(0) as u32) { let fl = n(1); p.flash = if fl <= -1e8 { f64::NEG_INFINITY } else { fl }; p.hits = n(2) as u32; }
        }
    }
}

/// The world message for the worklet: the save, and the clock it was taken at.
pub fn world_message(w: &World) -> String {
    use std::fmt::Write;
    let body = w.to_string();
    let mut out = String::with_capacity(body.len() + 256 + w.cogs.len() * 16);
    let _ = write!(out, r#"{{"type":"world","t":{},"paused":{},"at_start":{},"turns":["#, w.clock.sim_t, w.clock.paused, w.clock.at_start);
    for (i, c) in w.cogs.iter().enumerate() {
        if i > 0 { out.push(','); }
        let _ = write!(out, "[{},{}]", c.id, c.turns);
    }
    out.push_str(r#"],"skips":["#);
    let mut first_skip = true;
    for c in &w.cogs {
        if let Some(t) = &c.track {
            for d in &t.dots {
                if d.skip > w.clock.sim_t {
                    if !first_skip { out.push(','); }
                    first_skip = false;
                    let _ = write!(out, "[{},{},{},{}]", c.id, d.ring, d.a, d.skip.min(SKIP_FOREVER));
                }
            }
        }
    }
    out.push_str(r#"],"world":"#);
    out.push_str(&body);
    out.push('}');
    out
}

struct Fnv(u64);
impl Fnv {
    #[inline] fn new() -> Self { Fnv(0xcbf29ce484222325) }
    #[inline] fn byte(&mut self, b: u8) { self.0 ^= b as u64; self.0 = self.0.wrapping_mul(0x100000001b3); }
    #[inline] fn bytes(&mut self, s: &[u8]) { for &b in s { self.byte(b); } }
    #[inline] fn u32(&mut self, v: u32) { self.bytes(&v.to_le_bytes()); }
    #[inline] fn u64(&mut self, v: u64) { self.bytes(&v.to_le_bytes()); }
    #[inline] fn i32(&mut self, v: i32) { self.u32(v as u32); }
    #[inline] fn i64(&mut self, v: i64) { self.u64(v as u64); }
    #[inline] fn usize(&mut self, v: usize) { self.u64(v as u64); }
    #[inline] fn bool(&mut self, v: bool) { self.byte(v as u8); }
    #[inline] fn f64(&mut self, v: f64) {
        if v.is_finite() {
            let v = if v == 0.0 { 0.0 } else { v };
            self.u64(v.to_bits());
        } else {
            self.byte(0xff);
        }
    }
    #[inline] fn str(&mut self, s: &str) { self.usize(s.len()); self.bytes(s.as_bytes()); }
    fn part(&mut self, p: cogs_sim::Part) {
        match p {
            cogs_sim::Part::Pad(i) => { self.byte(1); self.u32(i); }
            cogs_sim::Part::Reader(i) => { self.byte(2); self.u32(i); }
            cogs_sim::Part::Pit(i) => { self.byte(3); self.u32(i); }
            cogs_sim::Part::String(i) => { self.byte(4); self.u32(i); }
            cogs_sim::Part::Deck(i) => { self.byte(5); self.u32(i); }
        }
    }
    fn links(&mut self, more: &[cogs_sim::MacroLink]) {
        self.usize(more.len());
        for l in more { self.part(l.to); self.i64(l.macro_); }
    }
    fn val(&mut self, v: &Value) {
        match v {
            Value::Null => self.byte(0),
            Value::Bool(b) => { self.byte(1); self.bool(*b); }
            Value::Number(n) => {
                self.byte(2);
                if let Some(i) = n.as_i64() { self.f64(i as f64); }
                else if let Some(u) = n.as_u64() { self.f64(u as f64); }
                else if let Some(f) = n.as_f64() { self.f64(f); }
            }
            Value::String(s) => { self.byte(3); self.str(s); }
            Value::Array(a) => { self.byte(4); self.usize(a.len()); for x in a { self.val(x); } }
            Value::Object(m) => { self.byte(5); self.map(m); }
        }
    }
    fn map(&mut self, m: &serde_json::Map<String, Value>) {
        self.usize(m.len());
        for (k, v) in m { self.str(k); self.val(v); }
    }
}

/// Fast zero-allocation signature deciding whether the world must go to the worklet again:
/// hashes every serialized field except the camera (`view`, `S.zoom`), and while playing ignores
/// plate phases (`th`) and ball kinematics (`bx`, `by`, `bvx`, `bvy`).
pub fn world_sig(w: &World) -> u64 {
    let mut h = Fnv::new();
    let s = &w.s;
    for x in [s.bpm, s.beats, s.seed, s.mesh_tol, s.coax_tol, s.snap_tol, s.v_ref, s.vel_curve,
        s.master, s.lookahead, s.max_step, s.windows, s.ids, s.ratios, s.grid, s.grid_base, s.grid_set] {
        h.f64(x);
    }
    for (k, v) in &s.extra {
        if k != "zoom" { h.str(k); h.val(v); }
    }
    h.map(&w.space);
    h.map(&w.climax);
    let paused = w.clock.paused;
    h.usize(w.cogs.len());
    for c in &w.cogs {
        h.u32(c.id); h.f64(c.x); h.f64(c.y); h.f64(c.n); h.f64(c.layer);
        if paused { h.f64(cogs_sim::wrap(c.th)); }
        h.f64(cogs_sim::wrap(c.th0)); h.f64(cogs_sim::wrap(c.tooth)); h.bool(c.free);
        match c.motor {
            Some(m) => { h.byte(1); h.f64(m.rpm); h.f64(m.revs); }
            None => h.byte(0),
        }
        match &c.track {
            None => h.byte(0),
            Some(t) => {
                h.byte(1);
                h.f64(t.root); h.f64(t.octave); h.f64(t.range); h.usize(t.scale); h.f64(t.div);
                h.map(&t.extra);
                h.usize(t.dots.len());
                for d in &t.dots {
                    h.f64(d.ring); h.f64(d.a); h.f64(d.p); h.f64(d.v); h.f64(d.len);
                }
            }
        }
    }
    h.usize(w.arms.len());
    for a in &w.arms { h.u32(a.id); h.u32(a.cog); h.f64(a.a); h.f64(a.r0); h.f64(a.len); h.f64(a.flex); }
    h.usize(w.pads.len());
    for p in &w.pads { h.u32(p.id); h.f64(p.x); h.f64(p.y); h.f64(p.r); h.map(&p.voice.raw); }
    h.usize(w.readers.len());
    for r in &w.readers {
        h.u32(r.id);
        match r.on { Some(id) => { h.byte(1); h.u32(id); } None => h.byte(0) }
        h.f64(r.x1); h.f64(r.y1); h.f64(r.x2); h.f64(r.y2);
        h.f64(r.tines); h.f64(r.comb_base); h.str(&r.comb_scale); h.map(&r.voice.raw);
    }
    h.usize(w.belts.len());
    for b in &w.belts { h.u32(b.id); h.u32(b.a); h.u32(b.b); h.bool(b.cross); }
    h.usize(w.strings.len());
    for s in &w.strings {
        h.u32(s.id); h.f64(s.x1); h.f64(s.y1); h.f64(s.x2); h.f64(s.y2); h.str(&s.kind);
        h.f64(s.f200); h.bool(s.quant); h.f64(s.decay); h.f64(s.damp); h.f64(s.hard); h.f64(s.level); h.f64(s.vel_sense);
    }
    h.usize(w.cams.len());
    for m in &w.cams {
        h.u32(m.id); h.u32(m.cog); h.f64(m.ang); h.f64(m.phase); h.str(&m.shape);
        for &x in &m.prof { h.f64(x); }
        match m.to { Some(id) => { h.byte(1); h.u32(id); } None => h.byte(0) }
        h.i64(m.macro_); h.links(&m.more); h.f64(m.lo); h.f64(m.hi);
    }
    h.usize(w.pits.len());
    for p in &w.pits {
        h.u32(p.id); h.f64(p.x); h.f64(p.y); h.f64(p.w); h.f64(p.h);
        h.map(&p.voice.raw);
        h.usize(p.notes.len()); for &n in &p.notes { h.i32(n); }
        h.usize(p.balls.len());
        for b in &p.balls {
            h.u32(b.id); h.i32(b.note);
            if paused { h.f64(b.x); h.f64(b.y); h.f64(b.vx); h.f64(b.vy); }
        }
    }
    for p in &w.probes {
        if !w.probe_alive(p) { continue; }
        h.u32(p.id);
        match p.host { Some(host) => { h.byte(1); h.str(host.name()); } None => h.byte(0) }
        h.u32(p.on); h.u32(p.ball); h.f64(p.r); h.f64(p.a); h.str(p.axis.name());
        match p.to { Some(t) => { h.byte(1); h.part(t); } None => h.byte(0) }
        h.i64(p.macro_); h.links(&p.more); match &p.param { Some(s) => { h.byte(1); h.str(s); } None => h.byte(0) } h.f64(p.lo); h.f64(p.hi);
    }
    h.usize(w.fields.len());
    for f in &w.fields {
        h.u32(f.id); h.f64(f.x); h.f64(f.y); h.f64(f.r); h.str(&f.mode); h.f64(f.diffuse); h.f64(f.level);
        h.f64(f.insert); h.str(&f.sync); h.f64(f.time); h.f64(f.fb); h.f64(f.tone); h.f64(f.ping); h.f64(f.size);
        h.f64(f.decay); h.f64(f.predelay); h.f64(f.verb_mode); h.f64(f.verb_color); h.str(&f.kind); h.f64(f.drive);
    }
    h.usize(w.lfos.len());
    for l in &w.lfos {
        h.u32(l.id); h.f64(l.x); h.f64(l.y); h.f64(l.r); h.str(&l.shape); h.str(&l.sync);
        h.f64(l.rate); h.f64(l.phase); h.f64(l.lo); h.f64(l.hi); h.links(&l.more);
    }
    h.bool(w.clock.paused);
    h.bool(w.clock.at_start);
    for c in &w.cogs {
        if let Some(t) = &c.track {
            for d in &t.dots {
                if d.skip > w.clock.sim_t {
                    h.u32(c.id); h.f64(d.ring); h.f64(d.a); h.f64(d.skip.min(SKIP_FOREVER));
                }
            }
        }
    }
    h.0
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_sig_tracks_relevant_fields() {
        let mut w = World::from_str(crate::WORLDS[0].1).unwrap();
        w.set_paused(false);
        let s0 = world_sig(&w);
        // Camera moves & zoom must not change sig
        w.view.x += 123.0;
        w.s.zoom *= 1.5;
        assert_eq!(world_sig(&w), s0, "view/zoom should not affect world_sig");
        // While playing, cog.th should not change sig
        if let Some(c) = w.cogs.first_mut() { c.th += 0.5; }
        assert_eq!(world_sig(&w), s0, "th while playing should not affect world_sig");
        // Pausing must change sig, and while paused th must change sig
        w.set_paused(true);
        let s_paused = world_sig(&w);
        assert_ne!(s_paused, s0);
        if let Some(c) = w.cogs.first_mut() { c.th += 0.5; }
        assert_ne!(world_sig(&w), s_paused, "th while paused should affect world_sig");
    }
}
