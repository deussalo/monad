//! The world, and its persistence: `serialize` / `deserialize` / `migrateSpace` / `climaxIn` from sim.js, with the
//! pit, probe, field and LFO parts of each from their own files. An older save's cams load as LFO discs locked to
//! their cogs (`cams_in`).

use crate::model::*;
use crate::voice::{js_num, num, truthy};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;

/// The machine. Parts refer to each other by id; after changing the part lists directly, call `solve()` (which
/// relinks) before `advance()`.
#[derive(Clone, Debug, Default)]
pub struct World {
    pub s: Settings,
    /// The room's reverb settings (cogs-dsp's): migrated and clamped on load.
    pub space: Map<String, Value>,
    /// The master line amp's settings (cogs-dsp's): clamped on load.
    pub climax: Map<String, Value>,
    pub view: View,
    pub cogs: Vec<Cog>,
    pub arms: Vec<Arm>,
    pub pads: Vec<Pad>,
    pub readers: Vec<Reader>,
    pub belts: Vec<Belt>,
    pub pits: Vec<Pit>,
    pub probes: Vec<Probe>,
    pub fields: Vec<Field>,
    /// LFO discs (lfo.rs)
    pub lfos: Vec<crate::lfo::Lfo>,
    pub next: u32,
    pub clock: Clock,
    pub stats: Stats,
    pub(crate) scratch: crate::sim::Scratch,
    pub(crate) rng: u64,
    /// Fingers on decks: where each has its record, for the audio side to take (`deck_touch`), and the decks held.
    pub touches: Vec<crate::deck::DeckTouch>,
    pub deck_held: Vec<u32>,
}

// ---------- the room ----------
/// SPACE_DEFS: dry, then verb.js VERB_DEFS: [key, min, max].
pub const SPACE_DEFS: [(&str, f64, f64); 23] = [
    ("dry", 0.0, 1.0), ("mode", 0.0, 19.0), ("color", 0.0, 2.0), ("wet", 0.0, 1.5), ("predelay", 0.0, 500.0), ("decay", 0.2, 60.0),
    ("size", 0.0, 1.0), ("attack", 0.0, 1.0), ("early", 0.0, 1.0), ("late", 0.0, 1.0), ("modRate", 0.05, 10.0), ("modDepth", 0.0, 1.0),
    ("highCut", 1000.0, 20000.0), ("lowCut", 10.0, 1000.0), ("bassMult", 0.25, 4.0), ("bassXover", 50.0, 2000.0), ("highShelf", -24.0, 0.0),
    ("highFreq", 500.0, 16000.0), ("earlyLate", 0.0, 1.0), ("width", 0.0, 1.5), ("shimmer", 0.0, 1.0), ("shimmerPitch", -12.0, 24.0),
    ("freeze", 0.0, 1.0),
];
/// sim.js SPACE as it starts: VERB_DEFAULT under the room's own.
pub fn space_default() -> Map<String, Value> {
    let v = json!({"dry":1,"mode":0,"color":1,"wet":0.26,"predelay":8,"decay":2,"size":0.55,"attack":0.15,"early":0.75,"late":0.7,
        "modRate":0.6,"modDepth":0.5,"highCut":9000,"lowCut":80,"bassMult":1.2,"bassXover":400,"highShelf":-4,"highFreq":5000,
        "earlyLate":0.6,"width":1,"shimmer":0,"shimmerPitch":12,"freeze":0});
    match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}
/// migrateSpace: a save from before this reverb maps its old keys across; every key is clamped to its range.
pub fn migrate_space(j: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(Value::Object(j)) = j else { return out };
    let mut o = j.clone();
    let old = ["highMult", "lowMult", "density", "diffusion", "duck", "lowCross", "highCross"];
    if !j.contains_key("mode") && old.iter().any(|k| j.contains_key(*k)) {
        let n = |k: &str| {
            let x = js_num(j.get(k));
            if x.is_finite() { Some(x) } else { None }
        };
        o = space_default();
        for k in ["dry", "wet", "predelay", "decay", "modRate", "shimmer", "shimmerPitch", "freeze", "width", "lowCut", "highCut"] {
            if let Some(x) = n(k) {
                o.insert(k.into(), num(x));
            }
        }
        if let Some(x) = n("size") {
            o.insert("size".into(), Value::from((js_max(0.2, x) / 0.2).ln() / 15f64.ln()));
        }
        if let Some(x) = n("highMult") {
            o.insert("highShelf".into(), Value::from(20.0 * js_max(1e-3, x).log10()));
        }
        if let Some(x) = n("lowMult") {
            o.insert("bassMult".into(), num(x));
        }
        if let Some(x) = n("lowCross") {
            o.insert("bassXover".into(), num(x));
        }
        if let Some(x) = n("highCross") {
            o.insert("highFreq".into(), num(x));
        }
        if let Some(x) = n("diffusion") {
            o.insert("early".into(), num(x));
        }
        if let Some(x) = n("density") {
            o.insert("late".into(), num(x));
        }
        if let Some(x) = n("modDepth") {
            o.insert("modDepth".into(), Value::from(x / 1.5));
        }
    }
    for (k, lo, hi) in SPACE_DEFS {
        let x = js_num(o.get(k));
        if x.is_finite() {
            out.insert(k.into(), num(clamp(x, lo, hi)));
        }
    }
    out
}
/// climax.js CLIMAX_DEFS: [key, min, max].
const CLIMAX_DEFS: [(&str, f64, f64); 13] = [
    ("on", 0.0, 1.0), ("drive", -6.0, 12.0), ("sat", 0.0, 150.0), ("classA", 0.0, 1.0), ("excite", 0.0, 10.0), ("air", 0.0, 10.0),
    ("airFreq", 5000.0, 16000.0), ("low", 0.0, 10.0), ("lowFreq", 40.0, 500.0), ("high", 0.0, 10.0), ("highFreq", 150.0, 5000.0),
    ("mix", 0.0, 1.0), ("out", -24.0, 6.0),
];
/// climaxIn: the saved line amp clamped to its ranges; a world from before it takes the defaults.
pub fn climax_in(j: Option<&Value>) -> Map<String, Value> {
    let mut out = match json!({"on":1,"drive":2,"sat":30,"classA":1,"excite":3,"air":2,"airFreq":10000,"low":0,"lowFreq":80,"high":0,"highFreq":3000,"mix":1,"out":0}) {
        Value::Object(m) => m,
        _ => unreachable!(),
    };
    let Some(Value::Object(j)) = j else { return out };
    for (k, lo, hi) in CLIMAX_DEFS {
        let x = js_num(j.get(k));
        if x.is_finite() {
            out.insert(k.into(), num(js_min(hi, js_max(lo, x))));
        }
    }
    out
}

// ---------- helpers on JSON objects ----------
fn obj<'a>(v: &'a Value, who: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object().ok_or_else(|| format!("{who}: not an object"))
}
fn arr<'a>(j: &'a Map<String, Value>, k: &str) -> &'a [Value] {
    j.get(k).and_then(|v| v.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}
/// A field read as JS reads `o.k` in arithmetic: missing is NaN (here: the default, since every save has them).
fn f(o: &Map<String, Value>, k: &str, d: f64) -> f64 {
    match o.get(k) {
        None => d,
        v => js_num(v),
    }
}
fn id(o: &Map<String, Value>) -> u32 {
    let x = js_num(o.get("id"));
    if x.is_finite() && x >= 0.0 { x as u32 } else { 0 }
}
fn s(o: &Map<String, Value>, k: &str, d: &str) -> String {
    o.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string()
}

impl World {
    pub fn new() -> World {
        World { space: space_default(), climax: climax_in(None), next: 1, rng: 0x2545F4914F6CDD1D, ..Default::default() }
    }

    /// The demo machine (sim.js demo(), without the camera fit, which is the app's).
    pub fn demo() -> World {
        let j: Value = serde_json::from_str(include_str!("../../../../cogs/src/default-world.json")).expect("default world");
        World::from_json(&j).expect("default world loads")
    }

    pub fn from_json(j: &Value) -> Result<World, String> {
        let mut w = World::new();
        w.deserialize(j)?;
        Ok(w)
    }
    pub fn from_str(s: &str) -> Result<World, String> {
        let j: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
        World::from_json(&j)
    }
    pub fn to_string(&self) -> String {
        serde_json::to_string(&self.serialize()).unwrap_or_default()
    }

    /// sim.js reload: replace the world from j, every surviving cog keeping its revolution count. The clock runs on.
    pub fn reload(&mut self, j: &Value) -> Result<(), String> {
        let turns: Vec<(u32, f64)> = self.cogs.iter().map(|c| (c.id, c.turns)).collect();
        self.deserialize(j)?;
        for c in &mut self.cogs {
            c.turns = turns.iter().find(|t| t.0 == c.id).map(|t| t.1).unwrap_or(0.0);
        }
        Ok(())
    }

    /// sim.js deserialize: every part is built and checked before any of the live world is replaced.
    pub fn deserialize(&mut self, jv: &Value) -> Result<(), String> {
        let j = obj(jv, "world")?;
        // cogs
        let mut cogs = Vec::new();
        for cv in arr(j, "cogs") {
            let c = obj(cv, "cog")?;
            let cid = id(c);
            let motor = if truthy(c.get("motor")) {
                let m = c.get("motor").and_then(|m| m.as_object());
                let g = |k| {
                    let x = m.map(|m| js_num(m.get(k))).unwrap_or(f64::NAN);
                    if x.is_nan() || x == 0.0 { 0.0 } else { x }
                };
                Some(Motor { rpm: g("rpm"), revs: g("revs") })
            } else {
                None
            };
            let th = f(c, "th", 0.0);
            let th0 = match c.get("th0") {
                None | Some(Value::Null) => th,
                v => js_num(v),
            };
            let tooth = {
                let x = f(c, "tooth", 0.0);
                if x.is_nan() { 0.0 } else { x }
            };
            let track = match c.get("track") {
                Some(Value::Object(t)) => {
                    let sc = t.get("scale").and_then(|v| v.as_str()).and_then(scale_ix);
                    let range = t.get("range").and_then(|v| v.as_f64());
                    let octave = t.get("octave").and_then(|v| v.as_f64());
                    let root = js_num(t.get("root"));
                    let ok = sc.is_some()
                        && range.map_or(false, |r| [1.0, 2.0, 3.0].contains(&r))
                        && octave.map_or(false, |o| (1..=7).any(|k| k as f64 == o))
                        && root >= 0.0
                        && root < 12.0;
                    if !ok {
                        return Err(format!("cog {cid}: track scale {}, range {}, octave {}, root {}",
                            t.get("scale").unwrap_or(&Value::Null), t.get("range").unwrap_or(&Value::Null),
                            t.get("octave").unwrap_or(&Value::Null), t.get("root").unwrap_or(&Value::Null)));
                    }
                    let mut dots = Vec::new();
                    for dv in arr(t, "dots") {
                        let d = obj(dv, "dot")?;
                        let mut dot = Dot::new(f(d, "ring", 0.0), f(d, "a", 0.0));
                        dot.p = f(d, "p", 1.0);
                        dot.v = f(d, "v", 1.0);
                        dot.len = f(d, "len", 1.0);
                        dots.push(dot);
                    }
                    let mut extra = Map::new();
                    for (k, v) in t {
                        if !["root", "octave", "range", "scale", "div", "dots"].contains(&k.as_str()) {
                            extra.insert(k.clone(), v.clone());
                        }
                    }
                    Some(Track { root, octave: octave.unwrap(), range: range.unwrap(), scale: sc.unwrap(), div: f(t, "div", 16.0), dots, extra })
                }
                _ => None,
            };
            cogs.push(Cog {
                id: cid, x: f(c, "x", 0.0), y: f(c, "y", 0.0), n: f(c, "n", 12.0), motor, layer: f(c, "layer", 0.0), th, th0, tooth, track,
                free: truthy(c.get("free")), w: 0.0, k: None, jam: false, turns: 0.0, driver: None, scrub: None,
            });
        }
        if cogs.iter().any(|c| c.th != c.th0) {
            self.clock.at_start = false;
        }
        let has_cog = |cid: u32| cogs.iter().any(|c| c.id == cid);
        let cog_ref = |v: Option<&Value>, who: String| -> Result<u32, String> {
            let x = js_num(v);
            if x.is_finite() && x >= 0.0 && has_cog(x as u32) && x == x.trunc() { Ok(x as u32) } else { Err(format!("{who}: no cog {}", v.unwrap_or(&Value::Null))) }
        };
        let mut arms = Vec::new();
        for av in arr(j, "arms") {
            let a = obj(av, "arm")?;
            let aid = id(a);
            arms.push(Arm {
                id: aid, cog: cog_ref(a.get("cog"), format!("arm {aid}"))?, a: f(a, "a", 0.0), r0: f(a, "r0", 0.0), len: f(a, "len", 4.0),
                flex: f(a, "flex", 0.5), cog_ix: 0, flash: f64::NEG_INFINITY, bend_t: f64::NEG_INFINITY, bend_a: 0.0,
            });
        }
        let mut belts = Vec::new();
        for bv in arr(j, "belts") {
            let b = obj(bv, "belt")?;
            let bid = id(b);
            belts.push(Belt {
                id: bid, a: cog_ref(b.get("a"), format!("belt {bid}"))?, b: cog_ref(b.get("b"), format!("belt {bid}"))?,
                cross: truthy(b.get("cross")), a_ix: 0, b_ix: 0,
            });
        }
        let mut pads = Vec::new();
        for pv in arr(j, "pads") {
            let p = obj(pv, "pad")?;
            let pid = id(p);
            pads.push(Pad {
                id: pid, x: f(p, "x", 0.0), y: f(p, "y", 0.0), r: f(p, "r", 12.0), voice: Voice::import(p.get("voice").unwrap_or(&Value::Null), pid)?,
                hits: 0, last_v: 0.0, flash: f64::NEG_INFINITY,
            });
        }
        let mut readers = Vec::new();
        for rv in arr(j, "readers") {
            let r = obj(rv, "reader")?;
            let rid = id(r);
            readers.push(Reader {
                id: rid, on: None, x1: f(r, "x1", 0.0), y1: f(r, "y1", 0.0), x2: f(r, "x2", 0.0), y2: f(r, "y2", 0.0),
                voice: Voice::import(r.get("voice").unwrap_or(&Value::Null), rid)?, tines: f(r, "tines", 0.0), comb_base: f(r, "combBase", 60.0),
                comb_scale: s(r, "combScale", "major"), seat: None, on_ix: None, hits: 0, last_v: 0.0, last_midi: 0.0, flash: f64::NEG_INFINITY,
            });
        }
        // an older save's cams: one on a missing cog is dropped, a link to a missing reader comes loose; they become
        // LFO discs locked to their cogs, below
        let mut cams = cams_in(j, &cogs, &readers);
        // A save from before seats: a reader lying wholly on a disc is seated on it.
        let readers_j = arr(j, "readers");
        for (i, r) in readers.iter_mut().enumerate() {
            let rj = readers_j[i].as_object().unwrap();
            let c: Option<&Cog> = match rj.get("on") {
                Some(Value::Null) => None,
                Some(v) => {
                    let cid = cog_ref(Some(v), format!("reader {}", r.id))?;
                    cogs.iter().find(|c| c.id == cid)
                }
                None => {
                    let mut best: Option<&Cog> = None;
                    for c in &cogs {
                        if c.track.is_some() && hypot(r.x1 - c.x, r.y1 - c.y) <= c.radius() && hypot(r.x2 - c.x, r.y2 - c.y) <= c.radius() {
                            if best.map_or(true, |b| c.layer > b.layer) {
                                best = Some(c);
                            }
                        }
                    }
                    best
                }
            };
            if let Some(c) = c {
                if c.track.is_some() {
                    crate::solve::seat_reader(r, c);
                }
            }
        }
        // A save from before styluses: the readers on a deck become its styluses, and go.
        let gone = crate::deck::migrate_styluses(&mut cogs, &mut readers);
        for m in &mut cams {
            m.more.retain(|l| !matches!(l.to, Part::Reader(t) if gone.contains(&t)));
        }
        // ball pits
        let mut pits = Vec::new();
        for pv in arr(j, "pits") {
            let p = obj(pv, "pit")?;
            pits.push(crate::pit::pit_in(p)?);
        }
        let mut next = World {
            cogs, arms, belts, pads, readers, pits, ..World::new()
        };
        next.lfos = arr(j, "lfos").iter().filter_map(|v| v.as_object()).map(crate::lfo::lfo_in).collect();
        for m in &cams {
            let l = cam_lfo(&next, m);
            next.lfos.push(l);
        }
        // a probe that rode a cam's follower rides that cam's LFO disc's reader now
        let rehosted = rehost_cam_probes(j, &cams);
        next.probes = crate::probe::probes_in(rehosted.as_ref().unwrap_or(j), &next);
        for p in &mut next.probes {
            if p.to.map_or(false, |t| matches!(t, Part::Reader(r) if gone.contains(&r))) {
                p.to = None;
            }
            p.more.retain(|l| !matches!(l.to, Part::Reader(t) if gone.contains(&t)));
        }
        next.fields = arr(j, "fields").iter().filter_map(|v| v.as_object()).map(crate::field::field_in).collect();

        // swap in
        self.cogs = std::mem::take(&mut next.cogs);
        self.arms = std::mem::take(&mut next.arms);
        self.belts = std::mem::take(&mut next.belts);
        self.pads = std::mem::take(&mut next.pads);
        self.readers = std::mem::take(&mut next.readers);
        self.pits = std::mem::take(&mut next.pits);
        self.probes = std::mem::take(&mut next.probes);
        self.fields = std::mem::take(&mut next.fields);
        self.lfos = std::mem::take(&mut next.lfos);
        self.next = 1 + self.max_id();
        // Object.assign(S, j.S)
        if let Some(Value::Object(sj)) = j.get("S") {
            self.assign_settings(sj);
        }
        for (k, v) in migrate_space(j.get("SPACE")) {
            self.space.insert(k, v);
        }
        self.climax = climax_in(j.get("climax"));
        if let Some(Value::Object(v)) = j.get("view") {
            for (k, x) in v {
                match k.as_str() {
                    "x" => self.view.x = js_num(Some(x)),
                    "y" => self.view.y = js_num(Some(x)),
                    _ => {
                        self.view.extra.insert(k.clone(), x.clone());
                    }
                }
            }
        }
        // Older saves schedule 60 ms ahead, too close for a phone's main thread.
        self.s.lookahead = js_max(self.s.lookahead, LOOKAHEAD_MIN);
        // the angles just read are the ones meant, whatever the clock's lead
        self.solve_speeds();
        Ok(())
    }

    fn assign_settings(&mut self, sj: &Map<String, Value>) {
        let s = &mut self.s;
        for (k, v) in sj {
            let x = js_num(Some(v));
            let slot = match k.as_str() {
                "bpm" => &mut s.bpm,
                "beats" => &mut s.beats,
                "seed" => &mut s.seed,
                "meshTol" => &mut s.mesh_tol,
                "coaxTol" => &mut s.coax_tol,
                "snapTol" => &mut s.snap_tol,
                "vRef" => &mut s.v_ref,
                "velCurve" => &mut s.vel_curve,
                "master" => &mut s.master,
                "lookahead" => &mut s.lookahead,
                "maxStep" => &mut s.max_step,
                "zoom" => &mut s.zoom,
                "windows" => &mut s.windows,
                "ids" => &mut s.ids,
                "ratios" => &mut s.ratios,
                "grid" => &mut s.grid,
                "gridBase" => &mut s.grid_base,
                "gridSet" => &mut s.grid_set,
                _ => {
                    s.extra.insert(k.clone(), v.clone());
                    continue;
                }
            };
            *slot = x;
        }
    }

    /// The largest id of any part (balls aside).
    pub fn max_id(&self) -> u32 {
        let mut m = 0;
        for i in self.cogs.iter().map(|o| o.id)
            .chain(self.arms.iter().map(|o| o.id))
            .chain(self.belts.iter().map(|o| o.id))
            .chain(self.pads.iter().map(|o| o.id))
            .chain(self.readers.iter().map(|o| o.id))
            .chain(self.pits.iter().map(|o| o.id))
            .chain(self.probes.iter().map(|o| o.id))
            .chain(self.fields.iter().map(|o| o.id))
            .chain(self.lfos.iter().map(|o| o.id))
        {
            m = m.max(i);
        }
        m
    }

    /// sim.js serialize: the `.cogs.json` save.
    pub fn serialize(&self) -> Value {
        let s = &self.s;
        let mut sj = Map::new();
        for (k, x) in [("bpm", s.bpm), ("beats", s.beats), ("seed", s.seed), ("meshTol", s.mesh_tol), ("coaxTol", s.coax_tol),
            ("snapTol", s.snap_tol), ("vRef", s.v_ref), ("velCurve", s.vel_curve), ("master", s.master), ("lookahead", s.lookahead),
            ("maxStep", s.max_step), ("zoom", s.zoom), ("windows", s.windows), ("ids", s.ids), ("ratios", s.ratios),
            ("grid", s.grid), ("gridBase", s.grid_base), ("gridSet", s.grid_set)]
        {
            sj.insert(k.into(), num(x));
        }
        for (k, v) in &s.extra {
            sj.insert(k.clone(), v.clone());
        }
        let mut view = Map::new();
        view.insert("x".into(), num(self.view.x));
        view.insert("y".into(), num(self.view.y));
        for (k, v) in &self.view.extra {
            view.insert(k.clone(), v.clone());
        }
        let cogs: Vec<Value> = self.cogs.iter().map(|c| {
            let track = match &c.track {
                None => Value::Null,
                Some(t) => {
                    let mut o = t.extra.clone();
                    o.insert("root".into(), num(t.root));
                    o.insert("octave".into(), num(t.octave));
                    o.insert("range".into(), num(t.range));
                    o.insert("scale".into(), json!(SCALES[t.scale].0));
                    o.insert("div".into(), num(t.div));
                    o.insert("dots".into(), Value::Array(t.dots.iter().map(|d| json!({"ring":num(d.ring),"a":num(d.a),"p":num(d.p),"v":num(d.v),"len":num(d.len)})).collect()));
                    Value::Object(o)
                }
            };
            let mut o = json!({"id":c.id,"x":num(c.x),"y":num(c.y),"n":num(c.n),
                "motor":c.motor.map(|m| json!({"rpm":num(m.rpm),"revs":num(m.revs)})).unwrap_or(Value::Null),
                "layer":num(c.layer),"th":num(wrap(c.th)),"th0":num(wrap(c.th0)),"tooth":num(wrap(c.tooth)),"track":track});
            // free of the tooth grid: written only when it is, so other saves stay as they were
            if c.free {
                o["free"] = json!(true);
            }
            o
        }).collect();
        let arms: Vec<Value> = self.arms.iter().map(|a| json!({"id":a.id,"cog":a.cog,"a":num(a.a),"r0":num(a.r0),"len":num(a.len),"flex":num(a.flex)})).collect();
        let pads: Vec<Value> = self.pads.iter().map(|p| json!({"id":p.id,"x":num(p.x),"y":num(p.y),"r":num(p.r),"voice":p.voice.to_json()})).collect();
        let readers: Vec<Value> = self.readers.iter().map(|r| json!({"id":r.id,"on":r.on,"x1":num(r.x1),"y1":num(r.y1),"x2":num(r.x2),"y2":num(r.y2),
            "voice":r.voice.to_json(),"tines":num(r.tines),"combBase":num(r.comb_base),"combScale":r.comb_scale})).collect();
        let belts: Vec<Value> = self.belts.iter().map(|b| json!({"id":b.id,"a":b.a,"b":b.b,"cross":b.cross})).collect();
        let pits: Vec<Value> = self.pits.iter().map(crate::pit::pit_out).collect();
        let probes: Vec<Value> = self.probes.iter().filter(|p| self.probe_alive(p)).map(|p| crate::probe::probe_out(p)).collect();
        let fields: Vec<Value> = self.fields.iter().map(crate::field::field_out).collect();
        let mut out = json!({"S":sj,"SPACE":self.space,"climax":self.climax,"view":view,"cogs":cogs,"arms":arms,"pads":pads,"readers":readers,
            "belts":belts,"pits":pits,"probes":probes,"fields":fields});
        // only when there are any: a world without one saves as before
        if !self.lfos.is_empty() {
            out["lfos"] = Value::Array(self.lfos.iter().map(crate::lfo::lfo_out).collect());
        }
        out
    }

    // ---------- lookups ----------
    pub fn cog_ix(&self, id: u32) -> Option<usize> {
        self.cogs.iter().position(|c| c.id == id)
    }
    pub fn cog(&self, id: u32) -> Option<&Cog> {
        self.cogs.iter().find(|c| c.id == id)
    }
    pub fn cog_mut(&mut self, id: u32) -> Option<&mut Cog> {
        self.cogs.iter_mut().find(|c| c.id == id)
    }
    pub fn reader_ix(&self, id: u32) -> Option<usize> {
        self.readers.iter().position(|c| c.id == id)
    }
    /// The voice of a voiced part.
    pub fn voice(&self, p: Part) -> Option<&Voice> {
        match p {
            Part::Pad(i) => self.pads.iter().find(|o| o.id == i).map(|o| &o.voice),
            Part::Reader(i) => self.readers.iter().find(|o| o.id == i).map(|o| &o.voice),
            Part::Pit(i) => self.pits.iter().find(|o| o.id == i).map(|o| &o.voice),
            Part::Deck(_) => None,
        }
    }
    pub fn voice_mut(&mut self, p: Part) -> Option<&mut Voice> {
        match p {
            Part::Pad(i) => self.pads.iter_mut().find(|o| o.id == i).map(|o| &mut o.voice),
            Part::Reader(i) => self.readers.iter_mut().find(|o| o.id == i).map(|o| &mut o.voice),
            Part::Pit(i) => self.pits.iter_mut().find(|o| o.id == i).map(|o| &mut o.voice),
            Part::Deck(_) => None,
        }
    }
    /// Whether a part takes macro links (a cam's, probe's or LFO's motion programs): a wave synth, or a deck.
    pub fn takes_macros(&self, p: Part) -> bool {
        match p {
            Part::Deck(i) => self.cogs.iter().any(|c| c.id == i && c.is_deck()),
            _ => self.voice(p).map(|v| v.kind) == Some(VoiceKind::Wave),
        }
    }
    pub fn part_exists(&self, p: Part) -> bool {
        match p {
            Part::Deck(i) => self.cogs.iter().any(|c| c.id == i && c.is_deck()),
            _ => self.voice(p).is_some(),
        }
    }

    /// Resolve every id reference to an index. Arms and belts on a missing cog are dropped, an LFO locked to one runs
    /// free, probe and LFO links to missing parts come loose (sim.js removeObj). A probe whose host is gone stays, dead, until
    /// `prune_probes` (as in the JS, it is not saved).
    pub fn relink(&mut self) {
        let cogs = &self.cogs;
        let ix = |id: u32| cogs.iter().position(|c| c.id == id);
        self.arms.retain(|a| ix(a.cog).is_some());
        for a in &mut self.arms {
            a.cog_ix = ix(a.cog).unwrap();
        }
        self.belts.retain(|b| ix(b.a).is_some() && ix(b.b).is_some());
        for b in &mut self.belts {
            b.a_ix = ix(b.a).unwrap();
            b.b_ix = ix(b.b).unwrap();
        }
        for l in &mut self.lfos {
            l.lock_ix = l.lock.and_then(ix);
            if l.lock_ix.is_none() {
                l.lock = None;
            }
        }
        for r in &mut self.readers {
            r.on_ix = r.on.and_then(ix);
        }
        for p in &mut self.probes {
            p.on_ix = match p.host {
                Some(Host::Arm) => self.arms.iter().position(|o| o.id == p.on),
                Some(Host::Cog) => ix(p.on),
                Some(Host::Ball) => self.pits.iter().position(|o| o.id == p.on),
                Some(Host::Lfo) => self.lfos.iter().position(|o| o.id == p.on),
                None => None,
            };
        }
        let mut probes = std::mem::take(&mut self.probes);
        for p in &mut probes {
            if let Some(t) = p.to {
                if !self.part_exists(t) {
                    p.to = None;
                }
            }
        }
        self.probes = probes;
        // further macro links to parts that have gone come loose
        let gone = |w: &World, l: &MacroLink| !w.part_exists(l.to);
        for k in 0..self.probes.len() {
            if self.probes[k].more.iter().any(|l| gone(self, l)) {
                let mut more = std::mem::take(&mut self.probes[k].more);
                more.retain(|l| !gone(self, l));
                self.probes[k].more = more;
            }
        }
        for k in 0..self.lfos.len() {
            if self.lfos[k].more.iter().any(|l| gone(self, l)) {
                let mut more = std::mem::take(&mut self.lfos[k].more);
                more.retain(|l| !gone(self, l));
                self.lfos[k].more = more;
            }
        }
    }
}

impl serde::Serialize for World {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        World::serialize(self).serialize(ser)
    }
}
impl<'de> serde::Deserialize<'de> for World {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(de)?;
        World::from_json(&v).map_err(serde::de::Error::custom)
    }
}

pub(crate) fn new_trail() -> VecDeque<[f64; 3]> {
    VecDeque::with_capacity(256)
}

// ---------- an older save's cams ----------
/// A cam as an older save has it: a profile on a cog, read by a follower at `ang`.
struct OldCam {
    id: u32,
    cog: u32,
    ang: f64,
    phase: f64,
    shape: String,
    /// its profile, CAM_N points: as saved, else its named shape's (motion.js camShape)
    prof: Vec<f64>,
    more: Vec<MacroLink>,
    lo: f64,
    hi: f64,
}
const CAM_N: usize = 64;
/// motion.js shapeAt: a cam's named shape at u (0 .. 1 of a turn); a name it did not know was a sine.
fn cam_shape_at(name: &str, u: f64) -> f64 {
    match name {
        "ramp up" => u,
        "ramp down" => 1.0 - u,
        "triangle" => 1.0 - (2.0 * u - 1.0).abs(),
        "square" => if u < 0.5 { 1.0 } else { 0.0 },
        "steps 4" => (u * 4.0).floor() / 3.0,
        "steps 8" => (u * 8.0).floor() / 7.0,
        "random" => {
            let k = (u * 8.0).floor();
            let x = (k * 12.9898 + 78.233).sin() * 43758.5453;
            x - x.floor()
        }
        _ => 0.5 - 0.5 * (TAU * u).cos(),
    }
}
/// The saved cams: one on a missing cog is dropped; its first link (a reader) leads its others.
fn cams_in(j: &Map<String, Value>, cogs: &[Cog], readers: &[Reader]) -> Vec<OldCam> {
    let mut out = Vec::new();
    for mv in arr(j, "cams") {
        let Some(m) = mv.as_object() else { continue };
        let cogv = js_num(m.get("cog"));
        if !(cogv.is_finite() && cogv >= 0.0 && cogs.iter().any(|c| c.id == cogv as u32)) {
            continue;
        }
        let shape = s(m, "shape", "sine");
        let prof = match m.get("prof") {
            Some(Value::Array(p)) if p.len() == CAM_N => p.iter().map(|x| {
                let v = js_num(Some(x));
                clamp(if v.is_nan() { 0.0 } else { v }, 0.0, 1.0)
            }).collect(),
            _ => (0..CAM_N).map(|i| to_fixed(cam_shape_at(&shape, i as f64 / CAM_N as f64), 3)).collect(),
        };
        let mut more = Vec::new();
        let to = js_num(m.get("to"));
        if let Some(r) = readers.iter().find(|r| r.id as f64 == to) {
            more.push(MacroLink { to: Part::Reader(r.id), macro_: clamp(to_int32(js_num(m.get("macro"))) as f64, 1.0, WAVE_MACROS as f64) as i64 });
        }
        for l in crate::probe::links_in(m.get("more"), MACRO_LINKS - 1) {
            if !more.contains(&l) { more.push(l) }
        }
        more.truncate(MACRO_LINKS);
        out.push(OldCam { id: id(m), cog: cogv as u32, ang: f(m, "ang", 0.0), phase: f(m, "phase", 0.0), shape, prof, more,
            lo: f(m, "lo", 0.0), hi: f(m, "hi", 1.0) });
    }
    out
}
/// The probes as saved, with any that rode a cam's follower moved onto the reader of the LFO disc that cam became;
/// None when there are none such. It read the follower's travel along its axis, scaled to its own travel: the reader's
/// way in and out is the same wave, turned over where the follower ran down the axis (lo and hi swapped for that).
fn rehost_cam_probes(j: &Map<String, Value>, cams: &[OldCam]) -> Option<Map<String, Value>> {
    let probes = j.get("probes")?.as_array()?;
    if !probes.iter().any(|p| p.get("host").and_then(|h| h.as_str()) == Some("cam")) {
        return None;
    }
    let mut out = j.clone();
    let list: Vec<Value> = probes.iter().filter_map(|p| {
        if p.get("host").and_then(|h| h.as_str()) != Some("cam") {
            return Some(p.clone());
        }
        let on = js_num(p.get("on"));
        let m = cams.iter().find(|m| m.id as f64 == on)?;
        let flip = match p.get("axis").and_then(|a| a.as_str()) {
            Some("reach") => false,
            Some("x") => m.ang.cos() < 0.0,
            _ => m.ang.sin() > 0.0,
        };
        let mut q = p.clone();
        q["host"] = json!("lfo");
        q["axis"] = json!("reach");
        if flip {
            let (lo, hi) = (q.get("lo").cloned().unwrap_or(json!(0)), q.get("hi").cloned().unwrap_or(json!(1)));
            q["lo"] = hi;
            q["hi"] = lo;
        }
        Some(q)
    }).collect();
    out.insert("probes".into(), Value::Array(list));
    Some(out)
}
/// A cam as an LFO disc locked to its cog: its shape (a drawn or random one's profile as it was), its phase where its
/// follower read it, its links; set down beside its cog where the follower stood, or the nearest clear place round it.
fn cam_lfo(w: &World, m: &OldCam) -> crate::lfo::Lfo {
    use crate::lfo::*;
    let c = w.cogs.iter().find(|c| c.id == m.cog).expect("cams_in keeps cams on cogs there");
    let r = 36.0;
    let reach = c.radius() + r + 14.0;
    let clear = |x: f64, y: f64| {
        w.cogs.iter().all(|o| hypot(o.x - x, o.y - y) >= o.radius() + r + 6.0)
            && w.pads.iter().all(|o| hypot(o.x - x, o.y - y) >= o.r + r + 6.0)
            && w.pits.iter().all(|o| hypot(o.x - x, o.y - y) >= o.w / 2.0 + r + 6.0)
            && w.lfos.iter().all(|o| hypot(o.x - x, o.y - y) >= o.r + r + 6.0)
    };
    let at = |k: i32| {
        let a = m.ang + k as f64 * 0.35;
        (c.x + a.cos() * reach, c.y + a.sin() * reach)
    };
    let (x, y) = (0..18).flat_map(|k| [k, -k]).map(at).find(|p| clear(p.0, p.1)).unwrap_or_else(|| at(0));
    let mut l = new_lfo(m.id, to_fixed(x, 2), to_fixed(y, 2));
    l.r = r;
    // the cam's own table, read as it read it (stepped for its square, steps and random; else in a line), under the
    // LFO shape that reads it so: what it played, it plays
    let named = match m.shape.as_str() {
        "sine" => "sine",
        "ramp up" => "saw up",
        "ramp down" => "saw down",
        "triangle" => "triangle",
        "square" => "square",
        "steps 4" => "steps 4",
        "steps 8" | "random" => "steps 8",
        _ => LFO_DRAWN,
    };
    l.set_table(named, m.prof.clone());
    l.ver = 0;
    let ph = m.ang / TAU - m.phase;
    l.phase = ph - ph.floor();
    l.lo = clamp(m.lo, 0.0, 1.0);
    l.hi = clamp(m.hi, 0.0, 1.0);
    l.more = m.more.clone();
    l.lock = Some(m.cog);
    l
}
