//! The wave synth (wave.worklet.js): three wavetable oscillators with their own amp and filter envelopes and filters,
//! sub and noise on ENV1, four envelopes, four LFOs, eight macros, a mod matrix, poly/mono/legato voicing with glide,
//! and a per-patch FX rack. Modulation runs per 32-sample slice: sources are sampled at the slice start and every
//! routed parameter is recomputed from its knob position plus the routes, as Serum does.

use crate::params::*;
use crate::patch::WavePatch;
use crate::table::{builtin, build_table, wave_spectra, WaveTable, WMIPS, WN};
use crate::verb::{Verb, VerbParams, V_ATTACK, V_COLOR, V_DECAY, V_EARLY, V_HIGHCUT, V_LATE, V_LOWCUT, V_MODDEPTH, V_MODE, V_MODRATE, V_PREDELAY, V_SIZE, V_WET};
use crate::{Rng, Sends, BLOCK, FIELD_SLOTS};
#[allow(unused_imports)]
use std::f64::consts::FRAC_PI_2;
use std::f64::consts::{SQRT_2, TAU};
use std::sync::Arc;

pub const WSLICE: usize = 32;
pub const WVOICES: usize = 24;
pub const WPOLY: usize = 16;
pub const WSTREAMS: f64 = 64.;
/// A motion's table: up to 128 points (an LFO's, a probe's).
pub const MOTION_POINTS: usize = 128;

#[derive(Clone, Copy, Debug)]
struct Route { s: usize, d: usize, amt: f64, bi: bool, ax: Option<usize>, ai: bool, cv: f64 }

#[derive(Clone, Copy, Debug)]
struct ModDest { idx: u16, base: f64, min: f64, span: f64, curve: Curve }
impl ModDest {
    fn new(params: &[ParamDef], idx: u16, base: f64) -> Self {
        let p = &params[idx as usize];
        let span = if p.curve == Curve::Log { (p.max / p.min).log2() } else { p.max - p.min };
        ModDest { idx, base, min: p.min, span, curve: p.curve }
    }
    #[inline(always)]
    fn denorm(&self, n: f64) -> f64 {
        let n = n.clamp(0., 1.);
        match self.curve {
            Curve::Log => self.min * crate::fast_exp2(n * self.span),
            Curve::Time => crate::fmadd(self.span, n * n * n, self.min),
            Curve::Int => crate::params::js_round(crate::fmadd(self.span, n, self.min)),
            Curve::Lin => crate::fmadd(self.span, n, self.min),
        }
    }
}

/// A patch compiled for the voices: knob positions normalised, routes packed, a table for each oscillator.
/// Build it off the audio thread (a harmonics table is an FFT per mip) and send it in `Cmd::Patch`.
pub struct CompiledPatch {
    base: [f64; NP],
    val: [f64; NP],
    routes: Vec<Route>,
    modded: Vec<u16>,
    voice_routes: Vec<Route>,
    voice_dests: Vec<ModDest>,
    all_dests: Vec<ModDest>,
    used_src: u32,
    voice_used_src: u32,
    voice_dyn_src: u32,
    lfo_rate_modded: u8,
    fx_routes: Vec<Route>,
    fx_dests: Vec<ModDest>,
    fx_active: [bool; 9],
    fx_has_tail: bool,
    any_fx: bool,
    tabs: [Arc<WaveTable>; WAVE_OSCS],
    harm: [[f64; WAVE_HARMS]; WAVE_OSCS],
    on: [bool; WAVE_OSCS],
    warp_mode: [u8; WAVE_OSCS],
    warp_mode2: [u8; WAVE_OSCS],
    ftype: [u8; WAVE_OSCS],
    fenv_needed: [bool; WAVE_OSCS],
    lfo_shape: [u8; WAVE_LFOS],
    lfo_retrig: [bool; WAVE_LFOS],
    lfo_sync: [f64; WAVE_LFOS],
    mode: u8,
    always: bool,
    glide_scale: bool,
    fx_on: [bool; 9],
    amp_on: bool,
    fx_order: [u8; 9],
    dist_mode: u8,
    verb_mode: u8,
    verb_color: u8,
    delay_sync: f64,
    ping: bool,
}
impl std::fmt::Debug for CompiledPatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_struct("CompiledPatch").field("routes", &self.routes.len()).finish() }
}
impl CompiledPatch {
    pub fn new(p: &WavePatch) -> Self { Self::compile(p, None) }
    /// As `new`, keeping `old`'s harmonics tables where the harmonics did not change (an edit of another knob is cheap).
    pub fn compile(p: &WavePatch, old: Option<&CompiledPatch>) -> Self {
        let params = wave_params();
        let mut base = [0.; NP];
        let mut val = [0.; NP];
        for i in 0..NP {
            let d = &params[i];
            let x = if p.values[i].is_finite() { p.values[i] } else { d.default };
            base[i] = wave_norm(d, x).clamp(0., 1.);
            if base[i].is_nan() { base[i] = 0.; }
            val[i] = wave_denorm(d, base[i]);
        }
        let mut routes = Vec::new();
        let mut modded: Vec<u16> = Vec::new();
        let mut voice_routes = Vec::new();
        let mut voice_modded: Vec<u16> = Vec::new();
        let mut used_src: u32 = 0;
        let mut voice_used_src: u32 = 0;
        let mut fx_routes = Vec::new();
        let mut fx_modded: Vec<u16> = Vec::new();
        for m in &p.mods {
            if m.amt == 0. || m.off || m.dst as usize >= NP { continue; }
            let r = Route { s: m.src as usize, d: m.dst as usize, amt: m.amt, bi: m.bi, ax: m.aux.map(|a| a as usize), ai: m.aux_inv, cv: m.curve };
            if r.s < 32 { used_src |= 1u32 << r.s; }
            if let Some(a) = r.ax { if a < 32 { used_src |= 1u32 << a; } }
            if is_fx_param(r.d) {
                if r.s >= SRC_MAC0 && r.s < SRC_MAC0 + WAVE_MACROS {
                    fx_routes.push(r);
                    if !fx_modded.contains(&m.dst) { fx_modded.push(m.dst); }
                }
            } else {
                if r.s < 32 { voice_used_src |= 1u32 << r.s; }
                if let Some(a) = r.ax { if a < 32 { voice_used_src |= 1u32 << a; } }
                voice_routes.push(r);
                if !voice_modded.contains(&m.dst) { voice_modded.push(m.dst); }
            }
            routes.push(r);
            if !modded.contains(&m.dst) { modded.push(m.dst); }
        }
        // Dynamic per-slice sources: ENVs (0..4) and LFOs (4..8)
        let voice_dyn_src = voice_used_src & ((1u32 << (SRC_LFO0 + WAVE_LFOS)) - 1);
        let mut lfo_rate_modded = 0u8;
        for i in 0..WAVE_LFOS {
            if voice_modded.contains(&((P_LFO0 + 2 * i) as u16)) { lfo_rate_modded |= 1u8 << i; }
        }
        let voice_dests: Vec<ModDest> = voice_modded.iter().map(|&d| ModDest::new(params, d, base[d as usize])).collect();
        let all_dests: Vec<ModDest> = modded.iter().map(|&d| ModDest::new(params, d, base[d as usize])).collect();
        let fx_dests: Vec<ModDest> = fx_modded.iter().map(|&d| ModDest::new(params, d, base[d as usize])).collect();
        let is_fx_mod = |idx: usize| fx_modded.contains(&(idx as u16));
        let mut fx_active = p.fx_on;
        if fx_active[FX_HYPER] && val[HYPER_MIX] <= 0. && val[HYPER_DIM] <= 0. && !is_fx_mod(HYPER_MIX) && !is_fx_mod(HYPER_DIM) { fx_active[FX_HYPER] = false; }
        if fx_active[FX_DIST] && ((val[DIST_MIX] <= 0. && !is_fx_mod(DIST_MIX)) || (p.dist_mode != 3 && val[DIST_DRIVE] <= 0. && !is_fx_mod(DIST_DRIVE))) { fx_active[FX_DIST] = false; }
        if fx_active[FX_FLANGER] && val[FLANGER_MIX] <= 0. && !is_fx_mod(FLANGER_MIX) { fx_active[FX_FLANGER] = false; }
        if fx_active[FX_PHASER] && val[PHASER_MIX] <= 0. && !is_fx_mod(PHASER_MIX) { fx_active[FX_PHASER] = false; }
        if fx_active[FX_CHORUS] && val[CHORUS_MIX] <= 0. && !is_fx_mod(CHORUS_MIX) { fx_active[FX_CHORUS] = false; }
        if fx_active[FX_DELAY] && val[DELAY_MIX] <= 0. && val[DELAY_FB] <= 0. && !is_fx_mod(DELAY_MIX) && !is_fx_mod(DELAY_FB) { fx_active[FX_DELAY] = false; }
        if fx_active[FX_REVERB] && val[REVERB_MIX] <= 0. && !is_fx_mod(REVERB_MIX) { fx_active[FX_REVERB] = false; }
        if fx_active[FX_COMP] && val[COMP_RATIO] <= 1.0 && val[COMP_GAIN] == 0.0 && !is_fx_mod(COMP_RATIO) && !is_fx_mod(COMP_GAIN) { fx_active[FX_COMP] = false; }
        if fx_active[FX_EQ]
            && val[EQ_LOW] == 0. && val[EQ_M1] == 0. && val[EQ_M2] == 0. && val[EQ_HIGH] == 0.
            && !is_fx_mod(EQ_LOW) && !is_fx_mod(EQ_M1) && !is_fx_mod(EQ_M2) && !is_fx_mod(EQ_HIGH)
        {
            fx_active[FX_EQ] = false;
        }
        let any_fx = fx_active.iter().any(|&x| x);
        let fx_has_tail = fx_active[FX_HYPER] || fx_active[FX_FLANGER] || fx_active[FX_PHASER] || fx_active[FX_CHORUS] || fx_active[FX_DELAY] || fx_active[FX_REVERB];
        let fenv_needed = std::array::from_fn(|i| p.osc[i].filter != 0 && (val[i * OSC_N + O_FAMT] != 0. || modded.contains(&((i * OSC_N + O_FAMT) as u16))));
        let tabs = std::array::from_fn(|i| {
            let o = &p.osc[i];
            if o.table == 1 {
                match old { Some(c) if c.harm_is_built(i) && c.harm[i] == o.harm => c.tabs[i].clone(),
                    _ => Arc::new(build_table(&wave_spectra("harmonics", &o.harm))) }
            } else { builtin()[o.table as usize].clone() }
        });
        CompiledPatch {
            base, val, routes, modded, voice_routes, voice_dests, all_dests, used_src, voice_used_src, voice_dyn_src, lfo_rate_modded, fx_routes, fx_dests, fx_active, fx_has_tail, any_fx, tabs,
            harm: std::array::from_fn(|i| if p.osc[i].table == 1 { p.osc[i].harm } else { [f64::NAN; WAVE_HARMS] }),
            on: std::array::from_fn(|i| p.osc[i].on), warp_mode: std::array::from_fn(|i| p.osc[i].warp_mode),
            warp_mode2: std::array::from_fn(|i| p.osc[i].warp2_mode), ftype: std::array::from_fn(|i| p.osc[i].filter),
            fenv_needed,
            lfo_shape: std::array::from_fn(|i| p.lfo[i].shape), lfo_retrig: std::array::from_fn(|i| p.lfo[i].retrig),
            lfo_sync: std::array::from_fn(|i| LFO_SYNCS[p.lfo[i].sync as usize].1),
            mode: p.voice_mode, always: p.glide_always, glide_scale: p.glide_scale, amp_on: p.amp_on, fx_on: p.fx_on, fx_order: p.fx_order,
            dist_mode: p.dist_mode, verb_mode: p.verb_mode, verb_color: p.verb_color, delay_sync: DELAY_SYNCS[p.delay_sync as usize].1, ping: p.delay_ping,
        }
    }
    fn harm_is_built(&self, i: usize) -> bool { !self.harm[i][0].is_nan() }
    /// The modulated knobs (routes' destinations), for the editor's moving dots.
    pub fn modded(&self) -> &[u16] { &self.modded }
    /// how long the rack rings on after its last note: the delay's echoes, the reverb's tail, or a short while
    fn fx_tail(&self, fxv: &[f64; NP]) -> f64 {
        if !self.fx_has_tail { return 0.; }
        let d = if self.fx_active[FX_DELAY] { 2. + 12. * self.val[DELAY_FB] } else { 0. };
        let r = if self.fx_active[FX_REVERB] { 1. + self.val[REVERB_PREDELAY] + 2.4 * self.val[REVERB_DECAY].max(fxv[REVERB_DECAY]) } else { 0. };
        d.max(r).max(0.3)
    }
}

/// A motion (an LFO or a probe on a macro): a table read at a phase that moves linearly with the frame, mapped into
/// lo..hi, linear or stepped; posted once per change, evaluated every slice on the notes' own clock.
#[derive(Clone, Copy, Debug)]
pub struct MotionProg {
    pub table: [f32; MOTION_POINTS],
    /// points used of `table` (up to 128 for an LFO or a probe, 1 for a ball's value)
    pub len: usize,
    pub step: bool,
    /// the frame where the phase is ph0
    pub f0: f64,
    pub ph0: f64,
    /// turns per second
    pub rate: f64,
    pub lo: f64,
    pub hi: f64,
    /// one-pole glide time in seconds; 0 takes the default (about 3 ms)
    pub glide: f64,
}
#[derive(Clone, Copy)]
pub(crate) struct Motion { pub(crate) p: MotionProg, pub(crate) g: f64, pub(crate) y: f64 }
pub(crate) fn motion_at(p: &MotionProg, frame: f64, fs: f64) -> f64 {
    let n = p.len.clamp(1, MOTION_POINTS);
    let ph = p.ph0 + p.rate * (frame - p.f0) / fs;
    let u = (ph - ph.floor()) * n as f64;
    let i = (u.floor() as usize) % n;
    let y = if p.step { p.table[i] as f64 } else { p.table[i] as f64 + (p.table[(i + 1) % n] as f64 - p.table[i] as f64) * (u - u.floor()) };
    p.lo + (p.hi - p.lo) * y
}

#[derive(Clone, Copy, Default)]
struct Env { st: u8, lv: f64 }
#[derive(Clone, Copy)]
struct EnvCoefs { a: f64, d: f64, r: f64, c0: f64, a_sl: f64, c1: f64, c2: f64, d_sl: f64, r_sl: f64 }
impl Default for EnvCoefs {
    fn default() -> Self { EnvCoefs { a: -1., d: -1., r: -1., c0: 0., a_sl: 0., c1: 0., c2: 0., d_sl: 0., r_sl: 0. } }
}
#[derive(Clone, Copy)]
struct OscState {
    ph: [f64; 8], env: Env, fenv: Env, ec: EnvCoefs, fc: EnvCoefs, z: [f32; 8], mph: f64,
    flt_cut: f64, flt_res: f64, flt_a1: f32, flt_a2: f32, flt_a3: f32, flt_k: f32,
    uni_nu: usize, uni_span: f64, uni_pan: f64, uni_spread: f64, uni_blend: f64, uni_level: f64,
    uni_det: [f64; 8], uni_gl: [f64; 8], uni_gr: [f64; 8],
}
impl Default for OscState {
    fn default() -> Self {
        OscState {
            ph: [0.; 8], env: Env::default(), fenv: Env::default(), ec: EnvCoefs::default(), fc: EnvCoefs::default(), z: [0.; 8], mph: 0.,
            flt_cut: -1., flt_res: -1., flt_a1: 0., flt_a2: 0., flt_a3: 0., flt_k: 0.,
            uni_nu: 0, uni_span: -1., uni_pan: 0., uni_spread: 0., uni_blend: 0., uni_level: -1.,
            uni_det: [1.; 8], uni_gl: [0.; 8], uni_gr: [0.; 8],
        }
    }
}
#[derive(Clone, Copy, Default)]
struct LfoState { ph: f64, held: f64, prev: f64 }

struct Voice {
    on: bool, mod_dirty: bool, slot: usize, ver: u64, vals: [f64; NP], src: [f64; NS], osc: [OscState; WAVE_OSCS], envs: [Env; WAVE_ENVS], ecs: [EnvCoefs; WAVE_ENVS],
    lfo: [LfoState; WAVE_LFOS], aenv: Env, aec: EnvCoefs, sub_ph: f64, nz: f64, dl: f64, dr: f64, kill: f64, age: u64, released: bool, key: u32,
    midi: f64, from: f64, glide_t: f64, t0: f64, off_at: f64, amp: f64, pan: f64, dark: f64, pl_u: f64, pr_u: f64, dc: f64, vel: f64, rand: f64, sends: Sends,
}
impl Voice {
    fn new() -> Self {
        Voice { on: false, mod_dirty: true, slot: 0, ver: 0, vals: [0.; NP], src: [0.; NS], osc: [OscState::default(); 3], envs: [Env::default(); 4], ecs: [EnvCoefs::default(); 4],
            lfo: [LfoState { ph: 0., held: 0.5, prev: 0.5 }; 4], aenv: Env::default(), aec: EnvCoefs::default(), sub_ph: 0., nz: 0., dl: 0., dr: 0., kill: 0., age: 0, released: false, key: 0,
            midi: 60., from: 60., glide_t: 0., t0: 0., off_at: 0., amp: 0., pan: 0., dark: 0., pl_u: 1., pr_u: 1., dc: 1., vel: 0., rand: 0., sends: Sends::default() }
    }
}

/// A stereo delay line for a rack's delay, from the engine's pool.
pub struct DelayLine { l: Vec<f32>, r: Vec<f32>, dirty: bool }
impl DelayLine { pub fn new(fs: f64) -> Self { let n = (fs * 2.1).ceil() as usize; DelayLine { l: vec![0.; n], r: vec![0.; n], dirty: false } } }

struct FxState {
    held: [f64; 2], hc: u32, cb: [Vec<f32>; 2], cw: i64, cph: f64,
    db: Option<Box<DelayLine>>, dw: usize, dlp: [f64; 2], d_tone: f64, d_tc: f64,
    eq: [[f64; 4]; 8], eq_key: [i64; 10], eqc: [[f64; 5]; 4], env: f64, comp_fs: f64, comp_at: f64, comp_re: f64,
    hb: [Vec<f32>; 2], hw: i64, hph: [f64; 7], fbuf: [Vec<f32>; 2], fw: i64, fph: f64,
    ap: [f64; 12], pph: f64, pz: [f64; 2], pa: [f64; 2],
    verb: Option<Box<Verb>>, verb_fresh: bool, vp: VerbParams, vl: [f32; BLOCK], vr: [f32; BLOCK],
}
impl FxState {
    fn new() -> Self {
        FxState { held: [0.; 2], hc: 0, cb: [vec![0.; 4096], vec![0.; 4096]], cw: 0, cph: 0., db: None, dw: 0, dlp: [0.; 2], d_tone: -1., d_tc: 0.,
            eq: [[0.; 4]; 8], eq_key: [i64::MIN; 10], eqc: [[0.; 5]; 4], env: 0., comp_fs: 0., comp_at: 0., comp_re: 0., hb: [vec![0.; 4096], vec![0.; 4096]], hw: 0, hph: [0.; 7],
            fbuf: [vec![0.; 1024], vec![0.; 1024]], fw: 0, fph: 0., ap: [0.; 12], pph: 0., pz: [0.; 2], pa: [0.; 2],
            verb: None, verb_fresh: false, vp: VerbParams::default(), vl: [0.; BLOCK], vr: [0.; BLOCK] }
    }
    fn reset(&mut self) {
        let db = self.db.take(); let verb = self.verb.take();
        let (mut cb, mut hb, mut fb) = (std::mem::take(&mut self.cb), std::mem::take(&mut self.hb), std::mem::take(&mut self.fbuf));
        for b in cb.iter_mut().chain(hb.iter_mut()).chain(fb.iter_mut()) { b.fill(0.); }
        *self = FxState { cb, hb, fbuf: fb, ..FxState::new_light() };
        self.db = db; self.verb = verb;
    }
    fn new_light() -> Self {
        FxState { held: [0.; 2], hc: 0, cb: [Vec::new(), Vec::new()], cw: 0, cph: 0., db: None, dw: 0, dlp: [0.; 2], d_tone: -1., d_tc: 0.,
            eq: [[0.; 4]; 8], eq_key: [i64::MIN; 10], eqc: [[0.; 5]; 4], env: 0., comp_fs: 0., comp_at: 0., comp_re: 0., hb: [Vec::new(), Vec::new()], hw: 0, hph: [0.; 7],
            fbuf: [Vec::new(), Vec::new()], fw: 0, fph: 0., ap: [0.; 12], pph: 0., pz: [0.; 2], pa: [0.; 2],
            verb: None, verb_fresh: false, vp: VerbParams::default(), vl: [0.; BLOCK], vr: [0.; BLOCK] }
    }
}

struct PartSlot {
    used: bool, has_motions: bool, id: u32, cp: Option<Arc<CompiledPatch>>, ver: u64, fx_ver: u64, mac: [f64; WAVE_MACROS], motions: [Option<Motion>; WAVE_MACROS], lfo_rates: [f64; WAVE_LFOS],
    last: Option<f64>, bus_l: [f32; BLOCK], bus_r: [f32; BLOCK], fx: FxState, fxv: [f64; NP], quiet: f64, live: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct NoteMsg { pub at: f64, pub part: u32, pub key: u32, pub midi: f64, pub amp: f64, pub vel: f64, pub pan: f64, pub hold: f64, pub dark: f64, pub sends: Sends }

pub(crate) struct Aux { pub l: [[f32; BLOCK]; FIELD_SLOTS], pub r: [[f32; BLOCK]; FIELD_SLOTS], pub used: [bool; FIELD_SLOTS], pub taps: Box<crate::tap::Taps> }
impl Aux {
    pub fn new(fs: f64) -> Self { Aux { l: [[0.; BLOCK]; FIELD_SLOTS], r: [[0.; BLOCK]; FIELD_SLOTS], used: [false; FIELD_SLOTS], taps: Box::new(crate::tap::Taps::new(fs)) } }
    pub fn clear(&mut self) { self.used = [false; FIELD_SLOTS]; }
    #[inline]
    pub fn take(&mut self, k: usize) -> (&mut [f32; BLOCK], &mut [f32; BLOCK]) {
        if !self.used[k] { self.used[k] = true; self.l[k].fill(0.); self.r[k].fill(0.); }
        (&mut self.l[k], &mut self.r[k])
    }
}

struct Scratch { ol: [f32; WSLICE], or: [f32; WSLICE], mix_l: [f32; WSLICE], mix_r: [f32; WSLICE], bws: [f64; 8] }

pub struct WaveSynth {
    fs: f64,
    inv_fs: f64,
    pub bpm: f64,
    voices: Vec<Voice>,
    active_mask: u32,
    slots: Vec<PartSlot>,
    sc: Scratch,
    queue: Vec<NoteMsg>,
    offs: Vec<(f64, u32)>,
    delays: Vec<Box<DelayLine>>,
    verbs: Vec<Box<Verb>>,
    ver: u64,
    streams: f64,
    uni_scale: f64,
    frame: u64,
    motion_glide: f64,
    pub watch: Option<u32>,
    w_age: i64,
    w_n: [f64; NP],
    w_slot: Option<usize>,
    pub dropped: u32,
    rng: Rng,
}

#[inline(always)]
fn wrap_pos1(x: f64) -> f64 { if x >= 1. { x - (x as u64) as f64 } else { x } }
#[inline(always)]
fn floor_i64(x: f64) -> i64 { let i = x as i64; if x < i as f64 { i - 1 } else { i } }

/* envelopes: linear attack, exponential decay and release, each reaching ~1% in its time.
 * Per-stage coefficients are cached independently and recomputed only when the active stage's time changes. */
#[inline(always)]
fn pow32(x: f64) -> f64 {
    let x = x * x; let x = x * x; let x = x * x; let x = x * x; x * x
}
#[cold]
#[inline(never)]
fn env_recalc_a(c: &mut EnvCoefs, a: f64, fs: f64) {
    c.a = a;
    c.c0 = 1. / (a.max(0.0005) * fs);
    c.a_sl = c.c0 * WSLICE as f64;
}
#[cold]
#[inline(never)]
fn env_recalc_d(c: &mut EnvCoefs, d: f64, fs: f64) {
    c.d = d;
    c.c1 = crate::fast_exp(-4.6 / (d.max(0.001) * fs));
    c.d_sl = pow32(c.c1);
}
#[cold]
#[inline(never)]
fn env_recalc_r(c: &mut EnvCoefs, r: f64, fs: f64) {
    c.r = r;
    c.c2 = crate::fast_exp(-4.6 / (r.max(0.001) * fs));
    c.r_sl = pow32(c.c2);
}
/// An envelope stepped a whole slice at once using cached per-stage coefficients.
#[inline]
fn env_step(e: &mut Env, c: &mut EnvCoefs, a: f64, d: f64, s: f64, r: f64, n: usize, fs: f64) -> f64 {
    match e.st {
        0 => return 0.,
        1 => {
            if c.a != a { env_recalc_a(c, a, fs); }
            e.lv += if n == WSLICE { c.a_sl } else { c.c0 * n as f64 };
            if e.lv >= 1. { e.lv = 1.; e.st = 2; }
        }
        2 => {
            if c.d != d { env_recalc_d(c, d, fs); }
            let k = if n == WSLICE { c.d_sl } else { c.c1.powi(n as i32) };
            e.lv = crate::fmadd(e.lv - s, k, s);
            if (e.lv - s).abs() < 1e-5 { e.lv = s; e.st = if s > 0. { 3 } else { 0 }; }
        }
        3 => { e.lv = s; }
        4 => {
            if c.r != r { env_recalc_r(c, r, fs); }
            let k = if n == WSLICE { c.r_sl } else { c.c2.powi(n as i32) };
            e.lv *= k;
            if e.lv < 1e-5 { e.lv = 0.; e.st = 0; }
        }
        _ => {}
    }
    e.lv
}
/// Headroom a phase warp needs above the note, for picking a mip level that stays under Nyquist.
#[inline]
fn warp_room(m: u8, w: f64) -> f64 { if (1..=6).contains(&m) { 1. + w.abs() * if m == 2 { 7. } else { 3. } } else { 1. } }
/// Phase warps: where in the table to read for phase q; -1 is silence (pwm's closed part). m is the modulator sine.
#[inline]
fn warp_q(mode: u8, q: f64, w: f64, m: f64) -> f64 {
    if w == 0. { return q; }
    let a = w.abs();
    match mode {
        1 => if w > 0. {
            if q <= 0. { 0. } else { crate::fast_exp2((1. + 3. * w) * crate::fast_log2(q)) }
        } else {
            let u = 1. - q;
            if u <= 0. { 1. } else { 1. - crate::fast_exp2((1. - 3. * w) * crate::fast_log2(u)) }
        },
        2 => wrap_pos1(q * (1. + a * 7.)),
        3 => { let d = 1. - 0.95 * a; if q < d { q / d } else { -1. } }
        4 => { let d = 0.5 + 0.45 * w; if q < d { q * 0.5 / d } else { 0.5 + (q - d) * 0.5 / (1. - d) } }
        5 => q + a * ((if q < 0.5 { q } else { 1. - q }) - q),
        6 => { let x = q + a * 1.5 * m; x - floor_i64(x) as f64 }
        _ => q,
    }
}
/// Amplitude warps on the value read.
#[inline]
fn warp_y(mode: u8, y: f64, q: f64, w: f64, m: f64) -> f64 {
    let a = w.abs();
    if a == 0. { return y; }
    match mode {
        7 => if q > 1. - a * 0.5 { -y } else { y },
        8 => { let l = crate::fast_exp2(1. + (1. - a) * 7.); crate::params::js_round(y * l) / l }
        9 => y * (1. - a * (0.5 - 0.5 * m)),
        10 => y * (1. - a + a * m),
        _ => y,
    }
}
#[inline]
fn lfo_at(shape: u8, ph: f64, l: &LfoState) -> f64 {
    match shape {
        1 => if ph < 0.5 { ph * 2. } else { 2. - ph * 2. },
        2 => ph,
        3 => 1. - ph,
        4 => if ph < 0.5 { 1. } else { 0. },
        5 => l.held,
        6 => { let u = ph * ph * (3. - 2. * ph); l.prev + (l.held - l.prev) * u }
        _ => 0.5 - 0.5 * crate::fast_cos_turns(ph),
    }
}
#[inline(always)]
fn hz(m: f64) -> f64 { 440. * crate::fast_exp2((m - 69.) * (1. / 12.)) }

/// RBJ shelving biquad coefficients
#[cold]
#[inline(never)]
fn shelf(f: f64, db: f64, fs: f64, high: bool) -> [f64; 5] {
    let a = crate::fast_exp10(db * 0.025); let t = f / fs; let (cs, sn) = (crate::fast_cos_turns(t), crate::fast_sin_turns(t)); let al = sn / 2. * SQRT_2; let sq = 2. * a.sqrt() * al;
    let (b0, b1, b2, a0, a1, a2);
    if high {
        b0 = a * ((a + 1.) + (a - 1.) * cs + sq); b1 = -2. * a * ((a - 1.) + (a + 1.) * cs); b2 = a * ((a + 1.) + (a - 1.) * cs - sq);
        a0 = (a + 1.) - (a - 1.) * cs + sq; a1 = 2. * ((a - 1.) - (a + 1.) * cs); a2 = (a + 1.) - (a - 1.) * cs - sq;
    } else {
        b0 = a * ((a + 1.) - (a - 1.) * cs + sq); b1 = 2. * a * ((a - 1.) - (a + 1.) * cs); b2 = a * ((a + 1.) - (a - 1.) * cs - sq);
        a0 = (a + 1.) + (a - 1.) * cs + sq; a1 = -2. * ((a - 1.) + (a + 1.) * cs); a2 = (a + 1.) + (a - 1.) * cs - sq;
    }
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}
/// RBJ bell biquad coefficients
#[cold]
#[inline(never)]
fn bell(f: f64, db: f64, q: f64, fs: f64) -> [f64; 5] {
    let a = crate::fast_exp10(db * 0.025); let t = f / fs; let (cs, sn) = (crate::fast_cos_turns(t), crate::fast_sin_turns(t)); let al = sn / (2. * q);
    let a0 = 1. + al / a;
    [(1. + al * a) / a0, -2. * cs / a0, (1. - al * a) / a0, -2. * cs / a0, (1. - al / a) / a0]
}
/// The EQ's four bands from its knobs (in their own units), low to high.
fn eq_coefs(v: &[f64; NP], fs: f64) -> [[f64; 5]; 4] {
    let top = 0.45 * fs;
    [shelf(v[EQ_LOWF].min(top), v[EQ_LOW], fs, false), bell(v[EQ_M1F].min(top), v[EQ_M1], v[EQ_M1Q], fs),
     bell(v[EQ_M2F].min(top), v[EQ_M2], v[EQ_M2Q], fs), shelf(v[EQ_HIGHF].min(top), v[EQ_HIGH], fs, true)]
}
/// What the EQ does at `hz`, in dB: its curve, for the editor.
pub fn eq_db(v: &[f64; NP], hz: f64, fs: f64) -> f64 {
    let w = TAU * hz / fs;
    let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2. * w).cos(), (2. * w).sin());
    eq_coefs(v, fs).iter().map(|c| {
        let (nr, ni) = (c[0] + c[1] * c1 + c[2] * c2, c[1] * s1 + c[2] * s2);
        let (dr, di) = (1. + c[3] * c1 + c[4] * c2, c[3] * s1 + c[4] * s2);
        10. * ((nr * nr + ni * ni) / (dr * dr + di * di).max(1e-18)).log10()
    }).sum()
}
#[inline(always)]
fn biquad(c: &[f64; 5], z: &mut [f64; 4], x: f64) -> f64 {
    let y = crate::fmadd(c[0], x, crate::fmadd(c[1], z[0], crate::fmadd(c[2], z[1], crate::fmadd(-c[3], z[2], -c[4] * z[3]))));
    z[1] = z[0]; z[0] = x; z[3] = z[2]; z[2] = y; y
}

impl WaveSynth {
    pub fn new(fs: f64, parts: usize, delays: usize, verbs: usize) -> Self {
        builtin();
        WaveSynth {
            fs, inv_fs: 1. / fs, bpm: 120., voices: (0..WVOICES).map(|_| Voice::new()).collect(), active_mask: 0,
            slots: (0..parts).map(|_| PartSlot { used: false, has_motions: false, id: 0, cp: None, ver: 0, fx_ver: 0, mac: [0.; 8], motions: [None; 8], lfo_rates: [0.; WAVE_LFOS], last: None,
                bus_l: [0.; BLOCK], bus_r: [0.; BLOCK], fx: FxState::new(), fxv: [0.; NP], quiet: 1e9, live: false }).collect(),
            sc: Scratch { ol: [0.; WSLICE], or: [0.; WSLICE], mix_l: [0.; WSLICE], mix_r: [0.; WSLICE], bws: [0.; 8] },
            queue: Vec::with_capacity(512), offs: Vec::with_capacity(512),
            delays: (0..delays).map(|_| Box::new(DelayLine::new(fs))).collect(),
            verbs: (0..verbs).map(|_| Box::new(Verb::new(fs, &VerbParams::default()))).collect(),
            ver: 0, streams: 0., uni_scale: 1., frame: 0, motion_glide: 1. - (-(WSLICE as f64) / (0.003 * fs)).exp(),
            watch: None, w_age: -1, w_n: [0.; NP], w_slot: None, dropped: 0, rng: Rng::new(0x5eed_0001),
        }
    }
    fn slot_of(&self, part: u32) -> Option<usize> { self.slots.iter().position(|s| s.used && s.id == part) }
    fn slot_for(&mut self, part: u32) -> Option<usize> {
        if let Some(i) = self.slot_of(part) { return Some(i); }
        let i = self.slots.iter().position(|s| !s.used)?;
        let s = &mut self.slots[i];
        s.used = true; s.has_motions = false; s.id = part; s.cp = None; s.fx_ver = 0; s.motions = [None; 8]; s.last = None; s.quiet = 1e9; s.live = false;
        s.fx.reset();
        Some(i)
    }
    /// A patch arrives whole, compiled. Returns the replaced patch, for the caller to drop off the audio thread if it wants.
    #[cold]
    #[inline(never)]
    pub fn set_patch(&mut self, part: u32, cp: Arc<CompiledPatch>) -> Option<Arc<CompiledPatch>> {
        let Some(i) = self.slot_for(part) else { self.dropped += 1; return Some(cp) };
        self.ver += 1;
        let s = &mut self.slots[i];
        if cp.fx_on[FX_DELAY] && s.fx.db.is_none() {
            let mut d = self.delays.pop().unwrap_or_else(|| Box::new(DelayLine::new(self.fs)));
            if d.dirty { d.l.fill(0.); d.r.fill(0.); d.dirty = false; }
            s.fx.db = Some(d); s.fx.dw = 0;
        }
        if cp.fx_on[FX_REVERB] && s.fx.verb.is_none() {
            let v = self.verbs.pop().unwrap_or_else(|| Box::new(Verb::new(self.fs, &VerbParams::default())));
            s.fx.verb = Some(v); s.fx.verb_fresh = true;
        }
        // the macros as they play: the knobs' values, or where a motion part has turned them
        for k in 0..WAVE_MACROS { s.mac[k] = match s.motions[k] { Some(m) => m.y, None => cp.base[P_MAC0 + k] }; }
        s.ver = self.ver;
        s.cp.replace(cp)
    }
    /// A part is gone: its voices stop, its pooled delay and reverb go back.
    #[cold]
    #[inline(never)]
    pub fn remove_part(&mut self, part: u32) -> Option<Arc<CompiledPatch>> {
        let i = self.slot_of(part)?;
        for (vi, v) in self.voices.iter_mut().enumerate() { if v.on && v.slot == i { v.on = false; self.active_mask &= !(1u32 << vi); } }
        let s = &mut self.slots[i];
        s.used = false;
        if let Some(d) = s.fx.db.take() { self.delays.push(d); }
        if let Some(v) = s.fx.verb.take() { self.verbs.push(v); }
        s.cp.take()
    }
    #[cold]
    #[inline(never)]
    pub fn motion(&mut self, part: u32, slot: usize, prog: Option<MotionProg>) {
        if slot >= WAVE_MACROS { return; }
        let Some(i) = self.slot_for(part) else { return };
        let fs = self.fs; let frame = self.frame as f64; let mg = self.motion_glide;
        let s = &mut self.slots[i];
        match prog {
            None => { s.motions[slot] = None; if let Some(cp) = &s.cp { s.mac[slot] = cp.base[P_MAC0 + slot]; } }
            Some(p) => {
                let g = if p.glide > 0. { 1. - (-(WSLICE as f64) / (p.glide * fs)).exp() } else { mg };
                let y = match s.motions[slot] { Some(o) => o.y, None => motion_at(&p, frame, fs) };
                s.motions[slot] = Some(Motion { p, g, y });
            }
        }
        s.has_motions = s.motions.iter().any(|m| m.is_some());
    }
    pub fn note(&mut self, m: NoteMsg) { if self.queue.len() < self.queue.capacity() { self.queue.push(m) } else { self.dropped += 1 } }
    pub fn off(&mut self, at: f64, key: u32) { if self.offs.len() < self.offs.capacity() { self.offs.push((at, key)) } else { self.dropped += 1 } }
    pub fn panic(&mut self) { for v in &mut self.voices { v.on = false; } self.active_mask = 0; self.queue.clear(); self.offs.clear(); }
    pub fn voices(&self) -> usize { self.active_mask.count_ones() as usize }
    /// Where the watched part's newest note had each routed knob (normalised) in the last block: (knob, position)
    /// pairs into out; returns how many.
    pub fn watched_into(&self, out: &mut [(u16, f64)]) -> usize {
        let (Some(si), true) = (self.w_slot, self.w_age >= 0) else { return 0 };
        let Some(cp) = &self.slots[si].cp else { return 0 };
        let mut n = 0;
        for &d in &cp.modded { if n < out.len() { out[n] = (d, self.w_n[d as usize]); n += 1; } }
        n
    }

    #[cold]
    #[inline(never)]
    fn start(&mut self, m: &NoteMsg) {
        let Some(si) = self.slot_of(m.part) else { return };
        let Some(cp) = self.slots[si].cp.clone() else { return };
        let fs = self.fs;
        let (mut live, mut free, mut oldest, mut mine, mut held) = (0, None::<usize>, None::<usize>, None::<usize>, false);
        for (i, v) in self.voices.iter().enumerate() {
            if !v.on { if free.is_none() { free = Some(i); } continue; }
            if v.kill != 0. { continue; }
            live += 1;
            if oldest.map_or(true, |o| v.age < self.voices[o].age) { oldest = Some(i); }
            if v.slot == si { if mine.map_or(true, |o| v.age > self.voices[o].age) { mine = Some(i); } if !v.released { held = true; } }
        }
        let gl = cp.val[P_GLIDE];
        // mono and legato: one voice per patch, gliding to the new note; mono restarts the envelopes from where they
        // are, legato only when the last note had already let go
        if cp.mode != 0 { if let Some(mi) = mine {
            for (i, v) in self.voices.iter_mut().enumerate() { if i != mi && v.on && v.slot == si { v.kill = 1.; } }
            let frame = self.frame;
            let from = if gl > 0. && (cp.always || held) { pitch(&self.voices[mi], m.at, fs) } else { m.midi };
            let gt = glide_time(&cp, from, m.midi);
            let v = &mut self.voices[mi];
            v.from = from; v.midi = m.midi; v.t0 = m.at; v.sends = m.sends; v.key = m.key; v.age = frame; v.amp = m.amp;
            v.vel = m.vel.clamp(0., 1.); v.glide_t = gt; v.off_at = m.at + m.hold.max(cp.val[P_GATE]) * fs; v.mod_dirty = true;
            self.slots[si].last = Some(m.midi);
            if cp.mode == 1 || !held { for o in &mut v.osc { o.env.st = 1; o.fenv.st = 1; } for e in &mut v.envs { e.st = 1; } v.aenv.st = 1; }
            v.released = false;
            return;
        } }
        if live >= WPOLY { if let Some(o) = oldest { self.voices[o].kill = 1.; } }
        let Some(vi) = free.or(oldest) else { return };
        let last = self.slots[si].last;
        let from = if gl > 0. && (cp.always || held) && last.is_some() { last.unwrap() } else { m.midi };
        self.slots[si].last = Some(m.midi);
        let mut r = [0.; 32];
        for x in &mut r { *x = self.rng.next(); }
        let frame = self.frame;
        let v = &mut self.voices[vi];
        v.on = true; self.active_mask |= 1u32 << vi; v.mod_dirty = true; v.kill = 0.; v.slot = si; v.ver = u64::MAX; v.age = frame; v.key = m.key; v.midi = m.midi; v.from = from;
        v.glide_t = glide_time(&cp, from, m.midi);
        v.amp = m.amp; v.pan = m.pan; v.dark = m.dark;
        let p_turns = (v.pan.clamp(-1., 1.) + 1.) * 0.125;
        v.pl_u = crate::fast_cos_turns(p_turns) * SQRT_2;
        v.pr_u = crate::fast_sin_turns(p_turns) * SQRT_2;
        v.dc = if v.dark > 0.02 { 1. - crate::fast_exp(-TAU * 16000. * crate::fast_exp(-v.dark * 3.2) / fs) } else { 1. };
        v.sends = m.sends; v.vel = m.vel.clamp(0., 1.); v.rand = r[0];
        v.t0 = m.at; v.off_at = m.at + m.hold.max(cp.val[P_GATE]) * fs; v.released = false; v.dl = 0.; v.dr = 0.;
        v.vals = cp.val;
        for i in 0..WAVE_OSCS {
            let o = &mut v.osc[i];
            o.env = Env { st: 1, lv: 0. }; o.fenv = Env { st: 1, lv: 0. }; o.z = [0.; 8];
            let ph = cp.val[i * OSC_N + O_PHASE];
            for j in 0..8 { o.ph[j] = ph + if j > 0 { r[1 + i * 7 + j - 1] } else { 0. }; }
        }
        for e in &mut v.envs { *e = Env { st: 1, lv: 0. }; }
        v.aenv = Env { st: 1, lv: 0. };
        for i in 0..WAVE_LFOS { v.lfo[i] = LfoState { ph: 0., held: r[22 + i * 2], prev: r[23 + i * 2] }; }
        v.sub_ph = 0.;
    }

    /// Render one block (BLOCK frames) of every patch, after its FX rack, into out (added); field sends into aux.
    pub(crate) fn process(&mut self, frame: u64, n: usize, out_l: &mut [f32], out_r: &mut [f32], aux: &mut Aux) {
        let fs = self.fs;
        self.frame = frame;
        // last block's demand sets this block's unison budget
        let per = self.streams / (n as f64 / WSLICE as f64).max(1.);
        self.uni_scale = if per > WSTREAMS { WSTREAMS / per } else { 1. };
        self.streams = 0.;
        self.w_age = -1;
        self.w_slot = self.watch.and_then(|p| self.slot_of(p));
        let any_motions = self.slots.iter().any(|s| s.used && s.has_motions);
        if self.active_mask != 0 || !self.queue.is_empty() || !self.offs.is_empty() || any_motions {
            // Hoist block-constant LFO rates per used slot
            let bpm_hz = self.bpm * (1. / 60.);
            for s in self.slots.iter_mut() {
                if !s.used { continue; }
                if let Some(cp) = &s.cp {
                    for i in 0..WAVE_LFOS {
                        let b = cp.lfo_sync[i];
                        s.lfo_rates[i] = if b != 0. { bpm_hz / b } else { cp.val[P_LFO0 + 2 * i] };
                    }
                }
            }
            let mut at = 0;
            while at < n {
                let sl = WSLICE.min(n - at);
                let t = (frame + (at + sl) as u64) as f64;
                if any_motions {
                    let fnow = (frame + at as u64) as f64;
                    for s in self.slots.iter_mut() {
                        if !s.used || !s.has_motions { continue; }
                        for k in 0..WAVE_MACROS { if let Some(mo) = &mut s.motions[k] { let x = motion_at(&mo.p, fnow, fs); mo.y += (x - mo.y) * mo.g; if s.cp.is_some() { s.mac[k] = mo.y; } } }
                    }
                }
                if !self.queue.is_empty() {
                    let mut i = 0;
                    while i < self.queue.len() { if self.queue[i].at < t { let m = self.queue.remove(i); self.start(&m); } else { i += 1; } }
                }
                if !self.offs.is_empty() {
                    let mut i = 0;
                    while i < self.offs.len() {
                        if self.offs[i].0 < t {
                            let key = self.offs.remove(i).1;
                            let mut om = self.active_mask;
                            while om != 0 {
                                let vi = om.trailing_zeros() as usize;
                                om &= om - 1;
                                let v = &mut self.voices[vi];
                                if v.key == key && !v.released { release(v); }
                            }
                        } else { i += 1; }
                    }
                }
                let mut vm = self.active_mask;
                while vm != 0 {
                    let vi = vm.trailing_zeros() as usize;
                    vm &= vm - 1;
                    let si = self.voices[vi].slot;
                    let s = &mut self.slots[si];
                    if !s.live { s.live = true; s.bus_l[..n].fill(0.); s.bus_r[..n].fill(0.); }
                    self.sc.mix_l[..sl].fill(0.); self.sc.mix_r[..sl].fill(0.);
                    self.render(vi, sl, at, aux);
                    if !self.voices[vi].on { self.active_mask &= !(1u32 << vi); }
                }
                at += sl;
            }
        }
        // each patch's voices are summed on its bus and go through its FX rack; a rack with a tail keeps running
        let bpm = self.bpm;
        for s in self.slots.iter_mut() {
            if !s.used { continue; }
            let Some(cp) = &s.cp else { continue };
            if s.live { s.quiet = 0.; } else {
                if !cp.fx_has_tail || s.quiet > cp.fx_tail(&s.fxv) * fs { continue; }
                s.quiet += n as f64; s.bus_l[..n].fill(0.); s.bus_r[..n].fill(0.);
            }
            if cp.any_fx {
                run_fx(cp, s.ver, &mut s.fx_ver, &mut s.fxv, &s.mac, &mut s.fx, &mut s.bus_l[..n], &mut s.bus_r[..n], bpm, fs);
            }
            for k in 0..n { out_l[k] += s.bus_l[k]; out_r[k] += s.bus_r[k]; }
            aux.taps.add(s.id, 0, &s.bus_l[..n], &s.bus_r[..n]);
            s.live = false;
        }
    }

    /// One voice for one slice: sources, routed values, then the oscillators through their filters.
    fn render(&mut self, vi: usize, n: usize, at: usize, aux: &mut Aux) {
        let fs = self.fs;
        let inv_fs = self.inv_fs;
        let now = (self.frame + at as u64) as f64;
        let v = &mut self.voices[vi];
        let s = &mut self.slots[v.slot];
        let Some(cp) = s.cp.as_deref() else { v.on = false; return };
        if !v.released && now >= v.off_at { release(v); }
        if cp.amp_on && v.aenv.st == 0 { v.on = false; return; }
        if v.ver != s.ver {
            v.vals = cp.val;
            v.ver = s.ver;
            v.mod_dirty = true;
            // Refresh slot LFO rates in case set_patch ran mid-block
            let bpm_hz = self.bpm * (1. / 60.);
            for i in 0..WAVE_LFOS {
                let b = cp.lfo_sync[i];
                s.lfo_rates[i] = if b != 0. { bpm_hz / b } else { cp.val[P_LFO0 + 2 * i] };
            }
        }
        let watched = self.w_slot == Some(v.slot) && v.age as i64 >= self.w_age;
        let used_src = if watched { cp.used_src } else { cp.voice_used_src };
        let lfo_rate = |vals: &[f64; NP], i: usize| {
            if (cp.lfo_rate_modded & (1u8 << i)) != 0 && cp.lfo_sync[i] == 0. { vals[P_LFO0 + 2 * i] } else { s.lfo_rates[i] }
        };
        let mac_moving = s.has_motions && (used_src & (((1u32 << WAVE_MACROS) - 1) << SRC_MAC0)) != 0;
        let active_routes = if watched { &cp.routes } else { &cp.voice_routes };
        if !active_routes.is_empty() && (cp.voice_dyn_src != 0 || mac_moving || v.mod_dirty || watched) {
            v.mod_dirty = false;
            let env_mask = used_src & ((1u32 << WAVE_ENVS) - 1);
            if env_mask != 0 {
                for i in 0..WAVE_ENVS { if (env_mask & (1u32 << i)) != 0 { v.src[SRC_ENV0 + i] = v.envs[i].lv; } }
            }
            let lfo_mask = (used_src >> SRC_LFO0) & ((1u32 << WAVE_LFOS) - 1);
            if lfo_mask != 0 {
                let t_sec = now * inv_fs;
                for i in 0..WAVE_LFOS {
                    if (lfo_mask & (1u32 << i)) == 0 { continue; }
                    let l = v.lfo[i];
                    let mut ph = l.ph;
                    if !cp.lfo_retrig[i] { ph = t_sec * lfo_rate(&v.vals, i); }
                    ph = wrap_pos1(ph + v.vals[P_LFO0 + 2 * i + 1]);
                    v.src[SRC_LFO0 + i] = lfo_at(cp.lfo_shape[i], ph, &l);
                }
            }
            let mac_mask = (used_src >> SRC_MAC0) & ((1u32 << WAVE_MACROS) - 1);
            if mac_mask != 0 {
                for i in 0..WAVE_MACROS { if (mac_mask & (1u32 << i)) != 0 { v.src[SRC_MAC0 + i] = s.mac[i]; } }
            }
            if (used_src & (1u32 << SRC_VEL)) != 0 { v.src[SRC_VEL] = v.vel; }
            if (used_src & (1u32 << SRC_NOTE)) != 0 { v.src[SRC_NOTE] = ((v.midi - 24.) * (1. / 84.)).clamp(0., 1.); }
            if (used_src & (1u32 << SRC_RAND)) != 0 { v.src[SRC_RAND] = v.rand; }

            let dests = if watched { &cp.all_dests } else { &cp.voice_dests };
            for d in dests { v.vals[d.idx as usize] = d.base; }
            for r in active_routes {
                let s_val = v.src[r.s];
                let x = if r.cv == 0. { s_val } else { mod_curve(s_val, r.cv) };
                let v_mod = if r.bi { crate::fmadd(x, 2., -1.) } else { x };
                let delta = match r.ax {
                    None => v_mod * r.amt,
                    Some(a) => v_mod * r.amt * if r.ai { 1. - v.src[a] } else { v.src[a] },
                };
                v.vals[r.d] += delta;
            }
            if watched {
                self.w_age = v.age as i64;
                for d in dests { self.w_n[d.idx as usize] = v.vals[d.idx as usize]; }
            }
            for d in dests { v.vals[d.idx as usize] = d.denorm(v.vals[d.idx as usize]); }
        }
        // the global envelope stands in for the oscillators' own: they open at once and stay open under it
        if cp.amp_on {
            for i in 0..WAVE_OSCS {
                let b = i * OSC_N;
                v.vals[b + O_A] = 0.; v.vals[b + O_S] = 1.;
                let e = &mut v.osc[i].env;
                if e.st >= 2 { *e = Env { st: 3, lv: 1. }; }
            }
        }
        let nf = n as f64;
        let inv_n = 1. / nf;
        let dt = nf * inv_fs;
        for i in 0..WAVE_LFOS {
            let nph = v.lfo[i].ph + lfo_rate(&v.vals, i) * dt;
            if nph >= 1. {
                v.lfo[i].prev = v.lfo[i].held;
                v.lfo[i].held = self.rng.next();
                v.lfo[i].ph = wrap_pos1(nph);
            } else {
                v.lfo[i].ph = nph;
            }
        }
        // the patch transposes itself: every note into it, from any part, sounds that far up or down
        let midi = pitch(v, now, fs) + 12. * v.vals[P_TOCT] + v.vals[P_TSEMI];
        let mut alive = false;
        for i in 0..WAVE_OSCS {
            if cp.on[i] && osc(v, cp, &mut self.sc, &mut self.streams, self.uni_scale, i, n, midi, fs) { alive = true; }
        }
        // sub and noise ride ENV1, sample by sample; the other envelopes only modulate, so they step a slice at a time
        let (sub_l, nz_l) = (v.vals[P_SUB], v.vals[P_NOISE]);
        for i in 1..WAVE_ENVS {
            if (used_src & (1u32 << (SRC_ENV0 + i))) == 0 || v.envs[i].st == 0 { continue; }
            let e = P_ENV0 + 4 * i;
            env_step(&mut v.envs[i], &mut v.ecs[i], v.vals[e], v.vals[e + 1], v.vals[e + 2], v.vals[e + 3], n, fs);
        }
        let has_sub_nz = sub_l > 0. || nz_l > 0.;
        if has_sub_nz {
            let e = P_ENV0;
            let (mut sp, mut nz) = (v.sub_ph, v.nz);
            let sinc = if sub_l > 0. { hz(midi + 12. * v.vals[P_SUBOCT]) * inv_fs } else { 0. };
            let ca = if nz_l > 0. { 1. - crate::fast_exp(-TAU * (0.45 * fs).min(200. * crate::fast_exp2(v.vals[P_COLOR] * 7.)) * inv_fs) } else { 0. };
            let q0 = v.envs[0].lv;
            let q1 = env_step(&mut v.envs[0], &mut v.ecs[0], v.vals[e], v.vals[e + 1], v.vals[e + 2], v.vals[e + 3], n, fs);
            let (mut ev, dq) = if cp.amp_on { (1., 0.) } else { (q0, (q1 - q0) * inv_n) };
            let rng = &mut self.rng;
            let nz_g = nz_l * 1.6;
            for k in 0..n {
                ev += dq;
                let mut y = 0.;
                if sub_l > 0. { y = crate::fmadd(crate::fast_sin_turns(sp), sub_l, y); sp += sinc; if sp >= 1. { sp -= 1.; } }
                if nz_l > 0. { nz = crate::fmadd(rng.next() * 2. - 1. - nz, ca, nz); y = crate::fmadd(nz, nz_g, y); }
                let ye = (y * ev) as f32;
                self.sc.mix_l[k] += ye; self.sc.mix_r[k] += ye;
            }
            v.sub_ph = sp; v.nz = nz;
            if v.envs[0].st != 0 { alive = true; }
        } else if (used_src & (1u32 << SRC_ENV0)) != 0 && v.envs[0].st != 0 {
            let e = P_ENV0;
            env_step(&mut v.envs[0], &mut v.ecs[0], v.vals[e], v.vals[e + 1], v.vals[e + 2], v.vals[e + 3], n, fs);
        }
        if cp.amp_on {
            let q0 = v.aenv.lv;
            let q1 = env_step(&mut v.aenv, &mut v.aec, v.vals[P_AMP0], v.vals[P_AMP0 + 1], v.vals[P_AMP0 + 2], v.vals[P_AMP0 + 3], n, fs);
            if q0 == q1 {
                if q0 != 1. {
                    let g = q0 as f32;
                    for k in 0..n { self.sc.mix_l[k] *= g; self.sc.mix_r[k] *= g; }
                }
            } else {
                let dq = ((q1 - q0) * inv_n) as f32;
                let mut e = q0 as f32;
                for k in 0..n { e += dq; self.sc.mix_l[k] *= e; self.sc.mix_r[k] *= e; }
            }
            alive = v.aenv.st != 0;
        }
        // the voice's level, the room's distance darkening and its place in the stereo field
        let amp = v.amp * v.vals[P_VOL] * 0.25;
        let (pl, pr) = (v.pl_u * amp, v.pr_u * amp);
        let dc = v.dc;
        let (mut dl, mut dr, mut kill) = (v.dl, v.dr, v.kill);
        let kstep = 1. / (0.005 * fs);
        let has_fx = v.sends.any();
        let dg = v.sends.dry;
        let (pl32, pr32) = (pl as f32, pr as f32);
        let (ml, mr) = (&mut self.sc.mix_l, &mut self.sc.mix_r);
        if dc >= 1. && kill == 0. {
            if has_fx {
                for k in 0..n {
                    let yl = ml[k] * pl32; let yr = mr[k] * pr32;
                    ml[k] = yl; mr[k] = yr;
                    s.bus_l[at + k] = crate::fmadd32(yl, dg, s.bus_l[at + k]);
                    s.bus_r[at + k] = crate::fmadd32(yr, dg, s.bus_r[at + k]);
                }
            } else {
                let (gl, gr) = (pl32 * dg, pr32 * dg);
                for k in 0..n {
                    s.bus_l[at + k] = crate::fmadd32(ml[k], gl, s.bus_l[at + k]);
                    s.bus_r[at + k] = crate::fmadd32(mr[k], gr, s.bus_r[at + k]);
                }
            }
        } else {
            for k in 0..n {
                let (mut xl, mut xr) = (ml[k] as f64, mr[k] as f64);
                if dc < 1. { dl = crate::fmadd(xl - dl, dc, dl); dr = crate::fmadd(xr - dr, dc, dr); xl = dl; xr = dr; }
                let mut g = 1.;
                if kill != 0. { kill = (kill - kstep).max(0.); g = kill; }
                let (yl, yr) = ((xl * pl * g) as f32, (xr * pr * g) as f32);
                ml[k] = yl; mr[k] = yr;
                s.bus_l[at + k] = crate::fmadd32(yl, dg, s.bus_l[at + k]);
                s.bus_r[at + k] = crate::fmadd32(yr, dg, s.bus_r[at + k]);
            }
        }
        // in a field: the dry part to the patch's bus, and the whole of it to each field's slot by its send
        if has_fx {
            for f in 0..FIELD_SLOTS {
                let a = v.sends.amt[f];
                if a == 0. { continue; }
                let (al, ar) = aux.take(f);
                for k in 0..n {
                    al[at + k] = crate::fmadd32(ml[k], a, al[at + k]);
                    ar[at + k] = crate::fmadd32(mr[k], a, ar[at + k]);
                }
            }
        }
        v.dl = dl; v.dr = dr;
        if v.kill != 0. { v.kill = kill; if kill <= 0. { v.on = false; } }
        if !alive { v.on = false; }
    }
}

#[cold]
#[inline(never)]
fn release(v: &mut Voice) {
    if v.released { return; }
    v.released = true;
    for o in &mut v.osc { if o.env.st != 0 { o.env.st = 4; } if o.fenv.st != 0 { o.fenv.st = 4; } }
    for e in &mut v.envs { if e.st != 0 { e.st = 4; } }
    if v.aenv.st != 0 { v.aenv.st = 4; }
}
/// the voice's pitch now, partway along its glide
fn pitch(v: &Voice, at: f64, fs: f64) -> f64 {
    if v.glide_t > 0. {
        let tt = (at - v.t0) / fs;
        v.midi + (v.from - v.midi) * crate::fast_exp(-tt / (v.glide_t / 4.6))
    } else { v.midi }
}
/// glide time; scaled, it is per octave of the interval, so short steps glide faster
fn glide_time(cp: &CompiledPatch, a: f64, b: f64) -> f64 { let g = cp.val[P_GLIDE]; if cp.glide_scale { g * (a - b).abs() / 12. } else { g } }

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn osc_warped(
    o: &mut OscState, sc: &mut Scratch, ta: &[f32], tb: &[f32], ff: f64,
    nu: usize, mono: bool, f: f64, inv_fs: f64, n: usize,
    wm: u8, wm2: u8, warp: f64, w2: f64, minc: f64,
) {
    let (ol, or) = (&mut sc.ol, &mut sc.or);
    let wnf = WN as f64;
    let mp0 = o.mph;
    let mut mp = mp0;
    for j in 0..nu {
        mp = mp0;
        let inc = f * o.uni_det[j] * inv_fs;
        let wl = if mono { 1. } else { o.uni_gl[j] };
        let gr_ = o.uni_gr[j];
        let mut ph = o.ph[j];
        for s in 0..n {
            let m = if minc != 0. { crate::fast_sin_turns(mp) } else { 0. };
            let mut q = warp_q(wm, ph, warp, m);
            let mut y = 0.;
            if q >= 0. && wm2 != 0 { q = warp_q(wm2, q, w2, m); }
            if q >= 0. {
                let x = q * wnf; let xi = (x as usize).min(WN - 1); let xf = x - xi as f64;
                let a = ta[xi] as f64 + (ta[xi + 1] - ta[xi]) as f64 * xf;
                let bb = tb[xi] as f64 + (tb[xi + 1] - tb[xi]) as f64 * xf;
                y = a + (bb - a) * ff;
                if wm >= 7 { y = warp_y(wm, y, q, warp, m); }
                if wm2 >= 7 { y = warp_y(wm2, y, q, w2, m); }
            }
            ol[s] += (y * wl) as f32; if !mono { or[s] += (y * gr_) as f32; }
            ph += inc; if ph >= 1. { ph -= 1.; }
            mp += minc; if mp >= 1. { mp -= 1.; }
        }
        o.ph[j] = ph;
    }
    o.mph = mp;
}

/// Vectorized 4-sample wavetable read & bilinear interpolation (same tables, same linear interp math).
/// Uses 32-bit fixed-point phase within a slice (top 11 bits = 0..2047 index, bottom 21 bits = frac)
/// while keeping long-term phase in f64 across slices.
#[inline(always)]
fn wt_read4_dual_acc<const FIRST: bool, const MONO: bool>(
    ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ol: &mut [f32; WSLICE], or: &mut [f32; WSLICE], s: usize,
    p0: u32, p1: u32, p2: u32, p3: u32,
    ff: f32, wl: f32, wr: f32,
) {
    const INV_FRAC21: f32 = 1.0 / 2_097_152.0;
    let i0 = (p0 >> 21) as usize;
    let i1 = (p1 >> 21) as usize;
    let i2 = (p2 >> 21) as usize;
    let i3 = (p3 >> 21) as usize;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let pv = vld1q_u32([p0, p1, p2, p3].as_ptr());
        let frac_u = vandq_u32(pv, vdupq_n_u32(0x1F_FFFF));
        let xf = vmulq_n_f32(vcvtq_f32_u32(frac_u), INV_FRAC21);
        let ap = ta.as_ptr();
        let bp = tb.as_ptr();
        let ap01 = vcombine_f32(vld1_f32(ap.add(i0)), vld1_f32(ap.add(i1)));
        let ap23 = vcombine_f32(vld1_f32(ap.add(i2)), vld1_f32(ap.add(i3)));
        let a0 = vuzp1q_f32(ap01, ap23);
        let a1 = vuzp2q_f32(ap01, ap23);
        let a = vfmaq_f32(a0, vsubq_f32(a1, a0), xf);
        let bp01 = vcombine_f32(vld1_f32(bp.add(i0)), vld1_f32(bp.add(i1)));
        let bp23 = vcombine_f32(vld1_f32(bp.add(i2)), vld1_f32(bp.add(i3)));
        let b0 = vuzp1q_f32(bp01, bp23);
        let b1 = vuzp2q_f32(bp01, bp23);
        let b = vfmaq_f32(b0, vsubq_f32(b1, b0), xf);
        let y = vfmaq_n_f32(a, vsubq_f32(b, a), ff);
        let olp = ol.as_mut_ptr().add(s);
        if MONO {
            vst1q_f32(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s);
            if FIRST {
                vst1q_f32(olp, vmulq_n_f32(y, wl));
                vst1q_f32(orp, vmulq_n_f32(y, wr));
            } else {
                vst1q_f32(olp, vfmaq_n_f32(vld1q_f32(olp), y, wl));
                vst1q_f32(orp, vfmaq_n_f32(vld1q_f32(orp), y, wr));
            }
        }
        return;
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use core::arch::x86_64::*;
        let pv = _mm_set_epi32(p3 as i32, p2 as i32, p1 as i32, p0 as i32);
        let frac_i = _mm_and_si128(pv, _mm_set1_epi32(0x1F_FFFF));
        let xf = _mm_mul_ps(_mm_cvtepi32_ps(frac_i), _mm_set1_ps(INV_FRAC21));
        let ap = ta.as_ptr();
        let bp = tb.as_ptr();
        let ap0 = _mm_castpd_ps(_mm_load_sd(ap.add(i0) as *const f64));
        let ap1 = _mm_castpd_ps(_mm_load_sd(ap.add(i1) as *const f64));
        let ap2 = _mm_castpd_ps(_mm_load_sd(ap.add(i2) as *const f64));
        let ap3 = _mm_castpd_ps(_mm_load_sd(ap.add(i3) as *const f64));
        let ap01 = _mm_movelh_ps(ap0, ap1);
        let ap23 = _mm_movelh_ps(ap2, ap3);
        let a0 = _mm_shuffle_ps(ap01, ap23, 0x88);
        let a1 = _mm_shuffle_ps(ap01, ap23, 0xDD);
        let a = _mm_add_ps(a0, _mm_mul_ps(_mm_sub_ps(a1, a0), xf));
        let bp0 = _mm_castpd_ps(_mm_load_sd(bp.add(i0) as *const f64));
        let bp1 = _mm_castpd_ps(_mm_load_sd(bp.add(i1) as *const f64));
        let bp2 = _mm_castpd_ps(_mm_load_sd(bp.add(i2) as *const f64));
        let bp3 = _mm_castpd_ps(_mm_load_sd(bp.add(i3) as *const f64));
        let bp01 = _mm_movelh_ps(bp0, bp1);
        let bp23 = _mm_movelh_ps(bp2, bp3);
        let b0 = _mm_shuffle_ps(bp01, bp23, 0x88);
        let b1 = _mm_shuffle_ps(bp01, bp23, 0xDD);
        let b = _mm_add_ps(b0, _mm_mul_ps(_mm_sub_ps(b1, b0), xf));
        let y = _mm_add_ps(a, _mm_mul_ps(_mm_sub_ps(b, a), _mm_set1_ps(ff)));
        let olp = ol.as_mut_ptr().add(s);
        if MONO {
            _mm_storeu_ps(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s);
            let wlv = _mm_set1_ps(wl);
            let wrv = _mm_set1_ps(wr);
            if FIRST {
                _mm_storeu_ps(olp, _mm_mul_ps(y, wlv));
                _mm_storeu_ps(orp, _mm_mul_ps(y, wrv));
            } else {
                _mm_storeu_ps(olp, _mm_add_ps(_mm_loadu_ps(olp), _mm_mul_ps(y, wlv)));
                _mm_storeu_ps(orp, _mm_add_ps(_mm_loadu_ps(orp), _mm_mul_ps(y, wrv)));
            }
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let pv = u32x4(p0, p1, p2, p3);
        let frac_u = v128_and(pv, u32x4_splat(0x1F_FFFF));
        let xf = f32x4_mul(f32x4_convert_u32x4(frac_u), f32x4_splat(INV_FRAC21));
        let ap = ta.as_ptr();
        let bp = tb.as_ptr();
        let ap01 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i0) as *const u64), ap.add(i1) as *const u64);
        let ap23 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i2) as *const u64), ap.add(i3) as *const u64);
        let a0 = i32x4_shuffle::<0, 2, 4, 6>(ap01, ap23);
        let a1 = i32x4_shuffle::<1, 3, 5, 7>(ap01, ap23);
        let a = f32x4_add(a0, f32x4_mul(f32x4_sub(a1, a0), xf));
        let bp01 = v128_load64_lane::<1>(v128_load64_zero(bp.add(i0) as *const u64), bp.add(i1) as *const u64);
        let bp23 = v128_load64_lane::<1>(v128_load64_zero(bp.add(i2) as *const u64), bp.add(i3) as *const u64);
        let b0 = i32x4_shuffle::<0, 2, 4, 6>(bp01, bp23);
        let b1 = i32x4_shuffle::<1, 3, 5, 7>(bp01, bp23);
        let b = f32x4_add(b0, f32x4_mul(f32x4_sub(b1, b0), xf));
        let y = f32x4_add(a, f32x4_mul(f32x4_sub(b, a), f32x4_splat(ff)));
        let olp = ol.as_mut_ptr().add(s) as *mut v128;
        if MONO {
            v128_store(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s) as *mut v128;
            let wlv = f32x4_splat(wl);
            let wrv = f32x4_splat(wr);
            if FIRST {
                v128_store(olp, f32x4_mul(y, wlv));
                v128_store(orp, f32x4_mul(y, wrv));
            } else {
                v128_store(olp, f32x4_add(v128_load(olp), f32x4_mul(y, wlv)));
                v128_store(orp, f32x4_add(v128_load(orp), f32x4_mul(y, wrv)));
            }
        }
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let xf = [
            ((p0 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p1 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p2 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p3 & 0x1F_FFFF) as f32) * INV_FRAC21,
        ];
        let idx = [i0, i1, i2, i3];
        for k in 0..4 {
            let ii = idx[k];
            let a = crate::fmadd32(ta[ii + 1] - ta[ii], xf[k], ta[ii]);
            let b = crate::fmadd32(tb[ii + 1] - tb[ii], xf[k], tb[ii]);
            let y = crate::fmadd32(b - a, ff, a);
            if MONO { ol[s + k] = y; }
            else if FIRST { ol[s + k] = y * wl; or[s + k] = y * wr; }
            else { ol[s + k] = crate::fmadd32(y, wl, ol[s + k]); or[s + k] = crate::fmadd32(y, wr, or[s + k]); }
        }
    }
}

#[inline(always)]
fn wt_read4_single_acc<const FIRST: bool, const MONO: bool>(
    ta: &[f32; WN + 1],
    ol: &mut [f32; WSLICE], or: &mut [f32; WSLICE], s: usize,
    p0: u32, p1: u32, p2: u32, p3: u32,
    wl: f32, wr: f32,
) {
    const INV_FRAC21: f32 = 1.0 / 2_097_152.0;
    let i0 = (p0 >> 21) as usize;
    let i1 = (p1 >> 21) as usize;
    let i2 = (p2 >> 21) as usize;
    let i3 = (p3 >> 21) as usize;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let pv = vld1q_u32([p0, p1, p2, p3].as_ptr());
        let frac_u = vandq_u32(pv, vdupq_n_u32(0x1F_FFFF));
        let xf = vmulq_n_f32(vcvtq_f32_u32(frac_u), INV_FRAC21);
        let ap = ta.as_ptr();
        let ap01 = vcombine_f32(vld1_f32(ap.add(i0)), vld1_f32(ap.add(i1)));
        let ap23 = vcombine_f32(vld1_f32(ap.add(i2)), vld1_f32(ap.add(i3)));
        let a0 = vuzp1q_f32(ap01, ap23);
        let a1 = vuzp2q_f32(ap01, ap23);
        let y = vfmaq_f32(a0, vsubq_f32(a1, a0), xf);
        let olp = ol.as_mut_ptr().add(s);
        if MONO {
            vst1q_f32(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s);
            if FIRST {
                vst1q_f32(olp, vmulq_n_f32(y, wl));
                vst1q_f32(orp, vmulq_n_f32(y, wr));
            } else {
                vst1q_f32(olp, vfmaq_n_f32(vld1q_f32(olp), y, wl));
                vst1q_f32(orp, vfmaq_n_f32(vld1q_f32(orp), y, wr));
            }
        }
        return;
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use core::arch::x86_64::*;
        let pv = _mm_set_epi32(p3 as i32, p2 as i32, p1 as i32, p0 as i32);
        let frac_i = _mm_and_si128(pv, _mm_set1_epi32(0x1F_FFFF));
        let xf = _mm_mul_ps(_mm_cvtepi32_ps(frac_i), _mm_set1_ps(INV_FRAC21));
        let ap = ta.as_ptr();
        let ap0 = _mm_castpd_ps(_mm_load_sd(ap.add(i0) as *const f64));
        let ap1 = _mm_castpd_ps(_mm_load_sd(ap.add(i1) as *const f64));
        let ap2 = _mm_castpd_ps(_mm_load_sd(ap.add(i2) as *const f64));
        let ap3 = _mm_castpd_ps(_mm_load_sd(ap.add(i3) as *const f64));
        let ap01 = _mm_movelh_ps(ap0, ap1);
        let ap23 = _mm_movelh_ps(ap2, ap3);
        let a0 = _mm_shuffle_ps(ap01, ap23, 0x88);
        let a1 = _mm_shuffle_ps(ap01, ap23, 0xDD);
        let y = _mm_add_ps(a0, _mm_mul_ps(_mm_sub_ps(a1, a0), xf));
        let olp = ol.as_mut_ptr().add(s);
        if MONO {
            _mm_storeu_ps(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s);
            let wlv = _mm_set1_ps(wl);
            let wrv = _mm_set1_ps(wr);
            if FIRST {
                _mm_storeu_ps(olp, _mm_mul_ps(y, wlv));
                _mm_storeu_ps(orp, _mm_mul_ps(y, wrv));
            } else {
                _mm_storeu_ps(olp, _mm_add_ps(_mm_loadu_ps(olp), _mm_mul_ps(y, wlv)));
                _mm_storeu_ps(orp, _mm_add_ps(_mm_loadu_ps(orp), _mm_mul_ps(y, wrv)));
            }
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let pv = u32x4(p0, p1, p2, p3);
        let frac_u = v128_and(pv, u32x4_splat(0x1F_FFFF));
        let xf = f32x4_mul(f32x4_convert_u32x4(frac_u), f32x4_splat(INV_FRAC21));
        let ap = ta.as_ptr();
        let ap01 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i0) as *const u64), ap.add(i1) as *const u64);
        let ap23 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i2) as *const u64), ap.add(i3) as *const u64);
        let a0 = i32x4_shuffle::<0, 2, 4, 6>(ap01, ap23);
        let a1 = i32x4_shuffle::<1, 3, 5, 7>(ap01, ap23);
        let y = f32x4_add(a0, f32x4_mul(f32x4_sub(a1, a0), xf));
        let olp = ol.as_mut_ptr().add(s) as *mut v128;
        if MONO {
            v128_store(olp, y);
        } else {
            let orp = or.as_mut_ptr().add(s) as *mut v128;
            let wlv = f32x4_splat(wl);
            let wrv = f32x4_splat(wr);
            if FIRST {
                v128_store(olp, f32x4_mul(y, wlv));
                v128_store(orp, f32x4_mul(y, wrv));
            } else {
                v128_store(olp, f32x4_add(v128_load(olp), f32x4_mul(y, wlv)));
                v128_store(orp, f32x4_add(v128_load(orp), f32x4_mul(y, wrv)));
            }
        }
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let xf = [
            ((p0 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p1 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p2 & 0x1F_FFFF) as f32) * INV_FRAC21,
            ((p3 & 0x1F_FFFF) as f32) * INV_FRAC21,
        ];
        let idx = [i0, i1, i2, i3];
        for k in 0..4 {
            let ii = idx[k];
            let y = crate::fmadd32(ta[ii + 1] - ta[ii], xf[k], ta[ii]);
            if MONO { ol[s + k] = y; }
            else if FIRST { ol[s + k] = y * wl; or[s + k] = y * wr; }
            else { ol[s + k] = crate::fmadd32(y, wl, ol[s + k]); or[s + k] = crate::fmadd32(y, wr, or[s + k]); }
        }
    }
}

#[inline(always)]
fn osc_stream<const FIRST: bool, const MONO: bool>(
    ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ol: &mut [f32; WSLICE], or: &mut [f32; WSLICE],
    ff: f32, ph_slot: &mut f64, inc: f64, wl: f32, wr: f32, n: usize,
) {
    const TURN32: f64 = 4_294_967_296.0;
    const INV_FRAC21: f32 = 1.0 / 2_097_152.0;
    let ph0 = wrap_pos1(*ph_slot);
    *ph_slot = wrap_pos1(ph0 + inc * n as f64);
    let mut p = (ph0 * TURN32) as u32;
    let dp = (inc * TURN32 + 0.5) as u64 as u32;
    let chunks = n & !3;
    let mut s = 0;
    if ff == 0.0 {
        while s < chunks {
            let p0 = p; let p1 = p0.wrapping_add(dp); let p2 = p1.wrapping_add(dp); let p3 = p2.wrapping_add(dp);
            p = p3.wrapping_add(dp);
            wt_read4_single_acc::<FIRST, MONO>(ta, ol, or, s, p0, p1, p2, p3, wl, wr);
            s += 4;
        }
        while s < n {
            let i = (p >> 21) as usize;
            let xf = ((p & 0x1F_FFFF) as f32) * INV_FRAC21;
            let y = crate::fmadd32(ta[i + 1] - ta[i], xf, ta[i]);
            if MONO { ol[s] = y; }
            else if FIRST { ol[s] = y * wl; or[s] = y * wr; }
            else { ol[s] = crate::fmadd32(y, wl, ol[s]); or[s] = crate::fmadd32(y, wr, or[s]); }
            p = p.wrapping_add(dp);
            s += 1;
        }
    } else {
        while s < chunks {
            let p0 = p; let p1 = p0.wrapping_add(dp); let p2 = p1.wrapping_add(dp); let p3 = p2.wrapping_add(dp);
            p = p3.wrapping_add(dp);
            wt_read4_dual_acc::<FIRST, MONO>(ta, tb, ol, or, s, p0, p1, p2, p3, ff, wl, wr);
            s += 4;
        }
        while s < n {
            let i = (p >> 21) as usize;
            let xf = ((p & 0x1F_FFFF) as f32) * INV_FRAC21;
            let a = crate::fmadd32(ta[i + 1] - ta[i], xf, ta[i]);
            let b = crate::fmadd32(tb[i + 1] - tb[i], xf, tb[i]);
            let y = crate::fmadd32(b - a, ff, a);
            if MONO { ol[s] = y; }
            else if FIRST { ol[s] = y * wl; or[s] = y * wr; }
            else { ol[s] = crate::fmadd32(y, wl, ol[s]); or[s] = crate::fmadd32(y, wr, or[s]); }
            p = p.wrapping_add(dp);
            s += 1;
        }
    }
}

#[inline(always)]
fn osc_plain(
    o: &mut OscState, sc: &mut Scratch, ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ff: f32, nu: usize, mono: bool, f: f64, inv_fs: f64, n: usize,
) {
    let f_inv = f * inv_fs;
    if mono {
        osc_stream::<true, true>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], 1., 0., n);
        return;
    }
    osc_stream::<true, false>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], o.uni_gl[0] as f32, o.uni_gr[0] as f32, n);
    for j in 1..nu {
        osc_stream::<false, false>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[j], f_inv * o.uni_det[j], o.uni_gl[j] as f32, o.uni_gr[j] as f32, n);
    }
}

/// Fast f32 `u^exp` for `u in [0, 1]`, `exp in [1, 4]` (<1.1e-5 abs error = 0.02 wavetable samples).
/// Uses degree-6 Chebyshev polynomial for `log2(1 + t)` on `[0, 1]` and degree-4 for `2^r` on `[0, 1]`.
#[inline(always)]
fn fast_pow_unit_f32(u: f32, exp: f32) -> f32 {
    let u = u.max(1e-20);
    let bits = u.to_bits();
    let e = ((bits >> 23) as i32 - 127) as f32;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    let t = m - 1.0;
    let lg = crate::fmadd32(-0.024568535, t, 0.117613085);
    let lg = crate::fmadd32(lg, t, -0.27269757);
    let lg = crate::fmadd32(lg, t, 0.4545085);
    let lg = crate::fmadd32(lg, t, -0.71731275);
    let lg = crate::fmadd32(lg, t, 1.4424535);
    let lg = crate::fmadd32(lg, t, 2.4434387e-6) + e;
    let x = (lg * exp).max(-126.0);
    let kf = x.floor();
    let r = x - kf;
    let p = crate::fmadd32(0.013670309, r, 0.051744998);
    let p = crate::fmadd32(p, r, 0.24160436);
    let p = crate::fmadd32(p, r, 0.6929729);
    let p = crate::fmadd32(p, r, 1.0000035);
    let scale = f32::from_bits(((kf as i32 + 127) as u32) << 23);
    p * scale
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
unsafe fn bend_read4_acc<const FIRST: bool, const MONO: bool, const NEG: bool, const DUAL: bool>(
    ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ol: &mut [f32; WSLICE], or: &mut [f32; WSLICE], s: usize,
    p0: u32, p1: u32, p2: u32, p3: u32,
    exp: f32, ff: f32, wl: f32, wr: f32,
) {
    use core::arch::wasm32::*;
    let one = f32x4_splat(1.0);
    // Exact 24-bit mantissa phase in [0, 1)
    let pv = u32x4(p0, p1, p2, p3);
    let mut u = f32x4_mul(f32x4_convert_u32x4(u32x4_shr(pv, 8)), f32x4_splat(1.0 / 16_777_216.0));
    if NEG { u = f32x4_sub(one, u); }
    u = f32x4_max(u, f32x4_splat(1e-20));
    // fast_log2(u) = e + poly6(m - 1)
    let e = f32x4_convert_i32x4(i32x4_sub(u32x4_shr(u, 23), i32x4_splat(127)));
    let m = v128_or(v128_and(u, u32x4_splat(0x007f_ffff)), u32x4_splat(0x3f80_0000));
    let t = f32x4_sub(m, one);
    let lg = f32x4_add(f32x4_mul(f32x4_splat(-0.024568535), t), f32x4_splat(0.117613085));
    let lg = f32x4_add(f32x4_mul(lg, t), f32x4_splat(-0.27269757));
    let lg = f32x4_add(f32x4_mul(lg, t), f32x4_splat(0.4545085));
    let lg = f32x4_add(f32x4_mul(lg, t), f32x4_splat(-0.71731275));
    let lg = f32x4_add(f32x4_mul(lg, t), f32x4_splat(1.4424535));
    let lg = f32x4_add(f32x4_add(f32x4_mul(lg, t), f32x4_splat(2.4434387e-6)), e);
    // fast_exp2(lg * exp)
    let x = f32x4_max(f32x4_mul(lg, f32x4_splat(exp)), f32x4_splat(-126.0));
    let kf = f32x4_floor(x);
    let r = f32x4_sub(x, kf);
    let p = f32x4_add(f32x4_mul(f32x4_splat(0.013670309), r), f32x4_splat(0.051744998));
    let p = f32x4_add(f32x4_mul(p, r), f32x4_splat(0.24160436));
    let p = f32x4_add(f32x4_mul(p, r), f32x4_splat(0.6929729));
    let p = f32x4_add(f32x4_mul(p, r), f32x4_splat(1.0000035));
    let scale = i32x4_shl(i32x4_add(i32x4_trunc_sat_f32x4(kf), i32x4_splat(127)), 23);
    let mut q = f32x4_mul(p, scale);
    if NEG { q = f32x4_sub(one, q); }
    q = f32x4_min(f32x4_max(q, f32x4_splat(0.0)), f32x4_splat(0.99999994));
    let pos = f32x4_mul(q, f32x4_splat(WN as f32));
    let xi = u32x4_min(u32x4_trunc_sat_f32x4(pos), u32x4_splat((WN - 1) as u32));
    let xf = f32x4_sub(pos, f32x4_convert_u32x4(xi));
    let i0 = u32x4_extract_lane::<0>(xi) as usize;
    let i1 = u32x4_extract_lane::<1>(xi) as usize;
    let i2 = u32x4_extract_lane::<2>(xi) as usize;
    let i3 = u32x4_extract_lane::<3>(xi) as usize;
    let ap = ta.as_ptr();
    let ap01 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i0) as *const u64), ap.add(i1) as *const u64);
    let ap23 = v128_load64_lane::<1>(v128_load64_zero(ap.add(i2) as *const u64), ap.add(i3) as *const u64);
    let a0 = i32x4_shuffle::<0, 2, 4, 6>(ap01, ap23);
    let a1 = i32x4_shuffle::<1, 3, 5, 7>(ap01, ap23);
    let a = f32x4_add(a0, f32x4_mul(f32x4_sub(a1, a0), xf));
    let y = if DUAL {
        let bp = tb.as_ptr();
        let bp01 = v128_load64_lane::<1>(v128_load64_zero(bp.add(i0) as *const u64), bp.add(i1) as *const u64);
        let bp23 = v128_load64_lane::<1>(v128_load64_zero(bp.add(i2) as *const u64), bp.add(i3) as *const u64);
        let b0 = i32x4_shuffle::<0, 2, 4, 6>(bp01, bp23);
        let b1 = i32x4_shuffle::<1, 3, 5, 7>(bp01, bp23);
        let b = f32x4_add(b0, f32x4_mul(f32x4_sub(b1, b0), xf));
        f32x4_add(a, f32x4_mul(f32x4_sub(b, a), f32x4_splat(ff)))
    } else {
        a
    };
    let olp = ol.as_mut_ptr().add(s) as *mut v128;
    if MONO {
        v128_store(olp, y);
    } else {
        let orp = or.as_mut_ptr().add(s) as *mut v128;
        let wlv = f32x4_splat(wl);
        let wrv = f32x4_splat(wr);
        if FIRST {
            v128_store(olp, f32x4_mul(y, wlv));
            v128_store(orp, f32x4_mul(y, wrv));
        } else {
            v128_store(olp, f32x4_add(v128_load(olp), f32x4_mul(y, wlv)));
            v128_store(orp, f32x4_add(v128_load(orp), f32x4_mul(y, wrv)));
        }
    }
}

#[inline(always)]
fn osc_bend_stream<const FIRST: bool, const MONO: bool, const NEG: bool>(
    ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ol: &mut [f32; WSLICE], or: &mut [f32; WSLICE],
    ff: f32, ph_slot: &mut f64, inc: f64, wl: f32, wr: f32, exp: f32, n: usize,
) {
    const TURN32: f64 = 4_294_967_296.0;
    const INV24: f32 = 1.0 / 16_777_216.0;
    let ph0 = wrap_pos1(*ph_slot);
    *ph_slot = wrap_pos1(ph0 + inc * n as f64);
    let mut p = (ph0 * TURN32) as u32;
    let dp = (inc * TURN32 + 0.5) as u64 as u32;
    let mut s = 0;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let chunks = n & !3;
        if ff == 0.0 {
            while s < chunks {
                let p0 = p; let p1 = p0.wrapping_add(dp); let p2 = p1.wrapping_add(dp); let p3 = p2.wrapping_add(dp);
                p = p3.wrapping_add(dp);
                unsafe { bend_read4_acc::<FIRST, MONO, NEG, false>(ta, tb, ol, or, s, p0, p1, p2, p3, exp, 0.0, wl, wr); }
                s += 4;
            }
        } else {
            while s < chunks {
                let p0 = p; let p1 = p0.wrapping_add(dp); let p2 = p1.wrapping_add(dp); let p3 = p2.wrapping_add(dp);
                p = p3.wrapping_add(dp);
                unsafe { bend_read4_acc::<FIRST, MONO, NEG, true>(ta, tb, ol, or, s, p0, p1, p2, p3, exp, ff, wl, wr); }
                s += 4;
            }
        }
    }
    while s < n {
        let u = ((p >> 8) as f32) * INV24;
        let q = if NEG { 1.0 - fast_pow_unit_f32(1.0 - u, exp) } else { fast_pow_unit_f32(u, exp) };
        let q = q.clamp(0.0, 0.99999994);
        let pos = q * (WN as f32);
        let i = (pos as usize).min(WN - 1);
        let xf = pos - i as f32;
        let a = crate::fmadd32(ta[i + 1] - ta[i], xf, ta[i]);
        let y = if ff == 0.0 { a } else {
            let b = crate::fmadd32(tb[i + 1] - tb[i], xf, tb[i]);
            crate::fmadd32(b - a, ff, a)
        };
        if MONO { ol[s] = y; }
        else if FIRST { ol[s] = y * wl; or[s] = y * wr; }
        else { ol[s] = crate::fmadd32(y, wl, ol[s]); or[s] = crate::fmadd32(y, wr, or[s]); }
        p = p.wrapping_add(dp);
        s += 1;
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn osc_bend(
    o: &mut OscState, sc: &mut Scratch, ta: &[f32; WN + 1], tb: &[f32; WN + 1],
    ff: f32, nu: usize, mono: bool, f: f64, inv_fs: f64, n: usize, warp: f64,
) {
    let f_inv = f * inv_fs;
    if warp < 0. {
        let exp = (1. - 3. * warp) as f32;
        if mono {
            osc_bend_stream::<true, true, true>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], 1., 0., exp, n);
            return;
        }
        osc_bend_stream::<true, false, true>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], o.uni_gl[0] as f32, o.uni_gr[0] as f32, exp, n);
        for j in 1..nu {
            osc_bend_stream::<false, false, true>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[j], f_inv * o.uni_det[j], o.uni_gl[j] as f32, o.uni_gr[j] as f32, exp, n);
        }
    } else {
        let exp = (1. + 3. * warp) as f32;
        if mono {
            osc_bend_stream::<true, true, false>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], 1., 0., exp, n);
            return;
        }
        osc_bend_stream::<true, false, false>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[0], f_inv * o.uni_det[0], o.uni_gl[0] as f32, o.uni_gr[0] as f32, exp, n);
        for j in 1..nu {
            osc_bend_stream::<false, false, false>(ta, tb, &mut sc.ol, &mut sc.or, ff, &mut o.ph[j], f_inv * o.uni_det[j], o.uni_gl[j] as f32, o.uni_gr[j] as f32, exp, n);
        }
    }
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn update_unison(o: &mut OscState, bws: &mut [f64; 8], nu: usize, span: f64, pan0: f64, spread: f64, blend: f64, level: f64) {
    o.uni_nu = nu; o.uni_span = span; o.uni_pan = pan0; o.uni_spread = spread; o.uni_blend = blend; o.uni_level = level;
    let norm_lvl = level * SQRT_2 / (nu as f64).sqrt();
    let mut sw = 0.;
    let inv_nm1 = if nu > 1 { 1. / (nu - 1) as f64 } else { 0. };
    for j in 0..nu {
        bws[j] = if nu > 1 { (1. + (blend - 0.5) * 2. * ((j as f64 * inv_nm1 - 0.5).abs() * 4. - 1.)).max(0.) } else { 1. };
        sw += bws[j] * bws[j];
    }
    let bn = if sw > 1e-9 { (nu as f64 / sw).sqrt() } else { 1. };
    if sw <= 1e-9 { bws.fill(1.); }
    for j in 0..nu {
        let frac = j as f64 * inv_nm1;
        let off = if nu > 1 { (frac - 0.5) * span } else { 0. };
        o.uni_det[j] = if off != 0. { crate::fast_exp2(off * (1. / 12.)) } else { 1. };
        let p = (pan0 + if nu > 1 { spread * (frac * 2. - 1.) } else { 0. }).clamp(-1., 1.);
        let turns = (p + 1.) * 0.125;
        let g = norm_lvl * bws[j] * bn;
        o.uni_gl[j] = crate::fast_cos_turns(turns) * g;
        o.uni_gr[j] = crate::fast_sin_turns(turns) * g;
    }
}

#[inline(never)]
fn update_svf(o: &mut OscState, cut: f64, res: f64, inv_fs: f64) {
    o.flt_cut = cut; o.flt_res = res;
    let g = crate::fast_tan_turns(0.5 * cut * inv_fs);
    let fk = 2. - 1.96 * res;
    let fa1 = 1. / (1. + g * (g + fk)); let fa2 = g * fa1; let fa3 = g * fa2;
    o.flt_a1 = fa1 as f32; o.flt_a2 = fa2 as f32; o.flt_a3 = fa3 as f32; o.flt_k = fk as f32;
}

/// One oscillator of one voice for one slice, into the voice's mix; false once its envelope has finished.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn osc(v: &mut Voice, cp: &CompiledPatch, sc: &mut Scratch, streams: &mut f64, uni_scale: f64, i: usize, n: usize, midi: f64, fs: f64) -> bool {
    let o = &mut v.osc[i];
    if o.env.st == 0 { return false; }
    let b = i * OSC_N;
    let vals = &v.vals;
    let level = vals[b + O_LEVEL];
    let (ea, ed, sus, er) = (vals[b + O_A], vals[b + O_D], vals[b + O_S], vals[b + O_R]);
    let mut ft = cp.ftype[i];
    let fenv = if cp.fenv_needed[i] {
        let lv = o.fenv.lv;
        if o.fenv.st != 0 {
            env_step(&mut o.fenv, &mut o.fc, vals[b + O_FA], vals[b + O_FD], vals[b + O_FS], vals[b + O_FR], n, fs);
        }
        lv
    } else { 0. };
    // a silent oscillator (level at 0, as B and C start) costs only its envelope
    if level < 1e-4 { env_step(&mut o.env, &mut o.ec, ea, ed, sus, er, n, fs); return o.env.st != 0; }
    let inv_fs = 1. / fs;
    let f = hz(midi + 12. * vals[b + O_OCT] + vals[b + O_SEMI] + vals[b + O_FINE] * 0.01);
    // unison under a budget: past WSTREAMS table reads per sample across all voices, every oscillator's unison thins
    let want = crate::params::js_round(vals[b + O_UNI]).clamp(1., 8.) as usize;
    *streams += want as f64;
    let nu = if uni_scale < 1. { (crate::params::js_round(want as f64 * uni_scale) as usize).max(1) } else { want };
    let span = vals[b + O_DETUNE] * vals[b + O_DETUNE] * 1.2;
    let tab = &cp.tabs[i];
    let (wm, wm2, warp, w2) = (cp.warp_mode[i], cp.warp_mode2[i], vals[b + O_WARP], vals[b + O_WARP2]);
    let fmax = f * crate::fast_exp2(span * (1. / 24.)) * warp_room(wm, warp) * warp_room(wm2, w2);
    let lim = 0.45 * fs / fmax.max(1.);
    let mut mip = 0;
    while mip < WMIPS - 1 && (1023 >> mip) as f64 > lim { mip += 1; }
    let fp = vals[b + O_POS] * (tab.frames - 1) as f64;
    let f0 = fp as usize; let ff = fp - f0 as f64; let f1 = (f0 + 1).min(tab.frames - 1);
    let (ta, tb) = (tab.frame(mip, f0), tab.frame(mip, f1));
    let (pan0, spread, blend) = (vals[b + O_PAN], vals[b + O_SPREAD], vals[b + O_BLEND]);
    if o.uni_nu != nu || o.uni_span != span || o.uni_pan != pan0 || o.uni_spread != spread || o.uni_blend != blend || o.uni_level != level {
        update_unison(o, &mut sc.bws, nu, span, pan0, spread, blend, level);
    }
    // the filter: cutoff from the knob, the key and the filter envelope (±6 octaves), set once per slice; a low-pass
    // left wide open (above 18 kHz, little resonance) is skipped
    let (mut a1, mut a2, mut a3, mut k) = (0f32, 0f32, 0f32, 0f32);
    if ft != 0 {
        let res = vals[b + O_RES];
        let cut_exp = vals[b + O_KEY] * (midi - 60.) * (1. / 12.) + vals[b + O_FAMT] * 6. * fenv;
        let cut = (if cut_exp != 0. { vals[b + O_CUT] * crate::fast_exp2(cut_exp) } else { vals[b + O_CUT] }).max(20.).min(fs * 0.45);
        if (ft == 1 || ft == 2) && cut >= 18000. && res < 0.2 {
            ft = 0;
        } else {
            if o.flt_cut != cut || o.flt_res != res {
                update_svf(o, cut, res, inv_fs);
            }
            a1 = o.flt_a1; a2 = o.flt_a2; a3 = o.flt_a3; k = o.flt_k;
        }
    }
    let drive = 1. + vals[b + O_DRIVE] * 8.;
    let has_drive = drive > 1.;
    let dn = if has_drive { 1. / drive.sqrt() } else { 1. };
    // one voice of unison is mono: read, drive and filter one channel, pan at the end
    let mono = nu == 1;
    let plain = (wm == 0 || wm == 1 && warp == 0.) && (wm2 == 0 || wm2 == 1 && w2 == 0.);
    let (mgl, mgr) = (o.uni_gl[0], o.uni_gr[0]);
    if plain {
        let ta_arr: &[f32; WN + 1] = ta.try_into().unwrap();
        let tb_arr: &[f32; WN + 1] = tb.try_into().unwrap();
        osc_plain(o, sc, ta_arr, tb_arr, if f0 == f1 { 0. } else { ff as f32 }, nu, mono, f, inv_fs, n);
    } else if wm == 1 && (wm2 == 0 || (wm2 == 1 && w2 == 0.)) {
        let ta_arr: &[f32; WN + 1] = ta.try_into().unwrap();
        let tb_arr: &[f32; WN + 1] = tb.try_into().unwrap();
        osc_bend(o, sc, ta_arr, tb_arr, if f0 == f1 { 0. } else { ff as f32 }, nu, mono, f, inv_fs, n, warp);
    } else {
        sc.ol[..n].fill(0.); if !mono { sc.or[..n].fill(0.); }
        let src = if i > 0 { 0 } else { OSC_N };
        let needs_m = |m: u8| m >= 6 && m != 7 && m != 8;
        let minc = if needs_m(wm) || needs_m(wm2) { hz(midi + 12. * vals[src + O_OCT] + vals[src + O_SEMI] + vals[src + O_FINE] * 0.01) * inv_fs } else { 0. };
        osc_warped(o, sc, ta, tb, ff, nu, mono, f, inv_fs, n, wm, wm2, warp, w2, minc);
    }
    // amp envelope, drive and filter per sample, in place, then into the voice's mix; the amp envelope is stepped per
    // slice in closed form and ramped linearly across it
    let e0 = o.env.lv;
    let e1 = env_step(&mut o.env, &mut o.ec, ea, ed, sus, er, n, fs);
    let e0f = e0 as f32;
    let def = ((e1 - e0) / n as f64) as f32;
    let (mgl32, mgr32) = (mgl as f32, mgr as f32);
    if has_drive {
        let (ol, or) = (&mut sc.ol, &mut sc.or);
        if mono {
            for s in 0..n { ol[s] = (crate::fast_tanh(ol[s] as f64 * drive) * dn) as f32; }
        } else {
            for s in 0..n {
                ol[s] = (crate::fast_tanh(ol[s] as f64 * drive) * dn) as f32;
                or[s] = (crate::fast_tanh(or[s] as f64 * drive) * dn) as f32;
            }
        }
    }
    if ft == 0 {
        if def == 0. {
            if mono {
                let (gl, gr) = (mgl32 * e0f, mgr32 * e0f);
                for s in 0..n {
                    sc.mix_l[s] = crate::fmadd32(sc.ol[s], gl, sc.mix_l[s]);
                    sc.mix_r[s] = crate::fmadd32(sc.ol[s], gr, sc.mix_r[s]);
                }
            } else if e0f == 1. {
                for s in 0..n { sc.mix_l[s] += sc.ol[s]; sc.mix_r[s] += sc.or[s]; }
            } else {
                for s in 0..n {
                    sc.mix_l[s] = crate::fmadd32(sc.ol[s], e0f, sc.mix_l[s]);
                    sc.mix_r[s] = crate::fmadd32(sc.or[s], e0f, sc.mix_r[s]);
                }
            }
        } else if mono {
            let mut e = e0f;
            for s in 0..n {
                e += def;
                let xe = sc.ol[s] * e;
                sc.mix_l[s] = crate::fmadd32(xe, mgl32, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(xe, mgr32, sc.mix_r[s]);
            }
        } else {
            let mut e = e0f;
            for s in 0..n {
                e += def;
                sc.mix_l[s] = crate::fmadd32(sc.ol[s], e, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(sc.or[s], e, sc.mix_r[s]);
            }
        }
        return true;
    }
    let z = &mut o.z;
    if ft == 1 {
        if mono {
            let (mut z0, mut z1) = (z[0], z[1]);
            let mut e = e0f;
            for s in 0..n {
                e += def;
                let x = sc.ol[s];
                let v3 = x - z1;
                let v1 = crate::fmadd32(a1, z0, a2 * v3);
                let v2 = crate::fmadd32(a2, z0, crate::fmadd32(a3, v3, z1));
                z0 = crate::fmadd32(2., v1, -z0);
                z1 = crate::fmadd32(2., v2, -z1);
                let xe = v2 * e;
                sc.mix_l[s] = crate::fmadd32(xe, mgl32, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(xe, mgr32, sc.mix_r[s]);
            }
            z[0] = z0; z[1] = z1;
        } else {
            let (mut z0l, mut z1l, mut z0r, mut z1r) = (z[0], z[1], z[4], z[5]);
            let mut e = e0f;
            for s in 0..n {
                e += def;
                let xl = sc.ol[s]; let xr = sc.or[s];
                let v3l = xl - z1l; let v3r = xr - z1r;
                let v1l = crate::fmadd32(a1, z0l, a2 * v3l);
                let v1r = crate::fmadd32(a1, z0r, a2 * v3r);
                let v2l = crate::fmadd32(a2, z0l, crate::fmadd32(a3, v3l, z1l));
                let v2r = crate::fmadd32(a2, z0r, crate::fmadd32(a3, v3r, z1r));
                z0l = crate::fmadd32(2., v1l, -z0l); z1l = crate::fmadd32(2., v2l, -z1l);
                z0r = crate::fmadd32(2., v1r, -z0r); z1r = crate::fmadd32(2., v2r, -z1r);
                sc.mix_l[s] = crate::fmadd32(v2l, e, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(v2r, e, sc.mix_r[s]);
            }
            z[0] = z0l; z[1] = z1l; z[4] = z0r; z[5] = z1r;
        }
    } else {
        svf_other(z, sc, n, ft, mono, a1, a2, a3, k, e0f, def, mgl32, mgr32);
    }
    true
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn svf_other(
    z: &mut [f32; 8], sc: &mut Scratch, n: usize, ft: u8, mono: bool,
    a1: f32, a2: f32, a3: f32, k: f32, e0: f32, de: f32, mgl: f32, mgr: f32,
) {
    if mono {
        let (mut z0, mut z1) = (z[0], z[1]);
        let mut e = e0;
        if ft == 2 || ft == 4 {
            let (mut z2, mut z3) = (z[2], z[3]);
            let lp_mode = ft == 2;
            for s in 0..n {
                e += de;
                let x = sc.ol[s];
                let v3 = x - z1;
                let v1 = crate::fmadd32(a1, z0, a2 * v3);
                let v2 = crate::fmadd32(a2, z0, crate::fmadd32(a3, v3, z1));
                z0 = crate::fmadd32(2., v1, -z0); z1 = crate::fmadd32(2., v2, -z1);
                let x2 = if lp_mode { v2 } else { x - crate::fmadd32(k, v1, v2) };
                let u3 = x2 - z3;
                let u1 = crate::fmadd32(a1, z2, a2 * u3);
                let u2 = crate::fmadd32(a2, z2, crate::fmadd32(a3, u3, z3));
                z2 = crate::fmadd32(2., u1, -z2); z3 = crate::fmadd32(2., u2, -z3);
                let y = if lp_mode { u2 } else { x2 - crate::fmadd32(k, u1, u2) };
                let xe = y * e;
                sc.mix_l[s] = crate::fmadd32(xe, mgl, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(xe, mgr, sc.mix_r[s]);
            }
            z[2] = z2; z[3] = z3;
        } else {
            for s in 0..n {
                e += de;
                let x = sc.ol[s];
                let v3 = x - z1;
                let v1 = crate::fmadd32(a1, z0, a2 * v3);
                let v2 = crate::fmadd32(a2, z0, crate::fmadd32(a3, v3, z1));
                z0 = crate::fmadd32(2., v1, -z0); z1 = crate::fmadd32(2., v2, -z1);
                let hp = x - crate::fmadd32(k, v1, v2);
                let y = match ft { 3 => hp, 5 => v1 * k, 6 => v2 + hp, _ => v2 - hp };
                let xe = y * e;
                sc.mix_l[s] = crate::fmadd32(xe, mgl, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(xe, mgr, sc.mix_r[s]);
            }
        }
        z[0] = z0; z[1] = z1;
    } else {
        let (mut z0l, mut z1l, mut z0r, mut z1r) = (z[0], z[1], z[4], z[5]);
        let mut e = e0;
        if ft == 2 || ft == 4 {
            let (mut z2l, mut z3l, mut z2r, mut z3r) = (z[2], z[3], z[6], z[7]);
            let lp_mode = ft == 2;
            for s in 0..n {
                e += de;
                let (xl, xr) = (sc.ol[s], sc.or[s]);
                let (v3l, v3r) = (xl - z1l, xr - z1r);
                let v1l = crate::fmadd32(a1, z0l, a2 * v3l);
                let v1r = crate::fmadd32(a1, z0r, a2 * v3r);
                let v2l = crate::fmadd32(a2, z0l, crate::fmadd32(a3, v3l, z1l));
                let v2r = crate::fmadd32(a2, z0r, crate::fmadd32(a3, v3r, z1r));
                z0l = crate::fmadd32(2., v1l, -z0l); z1l = crate::fmadd32(2., v2l, -z1l);
                z0r = crate::fmadd32(2., v1r, -z0r); z1r = crate::fmadd32(2., v2r, -z1r);
                let (x2l, x2r) = if lp_mode { (v2l, v2r) } else { (xl - crate::fmadd32(k, v1l, v2l), xr - crate::fmadd32(k, v1r, v2r)) };
                let (u3l, u3r) = (x2l - z3l, x2r - z3r);
                let u1l = crate::fmadd32(a1, z2l, a2 * u3l);
                let u1r = crate::fmadd32(a1, z2r, a2 * u3r);
                let u2l = crate::fmadd32(a2, z2l, crate::fmadd32(a3, u3l, z3l));
                let u2r = crate::fmadd32(a2, z2r, crate::fmadd32(a3, u3r, z3r));
                z2l = crate::fmadd32(2., u1l, -z2l); z3l = crate::fmadd32(2., u2l, -z3l);
                z2r = crate::fmadd32(2., u1r, -z2r); z3r = crate::fmadd32(2., u2r, -z3r);
                let (yl, yr) = if lp_mode { (u2l, u2r) } else { (x2l - crate::fmadd32(k, u1l, u2l), x2r - crate::fmadd32(k, u1r, u2r)) };
                sc.mix_l[s] = crate::fmadd32(yl, e, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(yr, e, sc.mix_r[s]);
            }
            z[2] = z2l; z[3] = z3l; z[6] = z2r; z[7] = z3r;
        } else {
            for s in 0..n {
                e += de;
                let (xl, xr) = (sc.ol[s], sc.or[s]);
                let (v3l, v3r) = (xl - z1l, xr - z1r);
                let v1l = crate::fmadd32(a1, z0l, a2 * v3l);
                let v1r = crate::fmadd32(a1, z0r, a2 * v3r);
                let v2l = crate::fmadd32(a2, z0l, crate::fmadd32(a3, v3l, z1l));
                let v2r = crate::fmadd32(a2, z0r, crate::fmadd32(a3, v3r, z1r));
                z0l = crate::fmadd32(2., v1l, -z0l); z1l = crate::fmadd32(2., v2l, -z1l);
                z0r = crate::fmadd32(2., v1r, -z0r); z1r = crate::fmadd32(2., v2r, -z1r);
                let (hpl, hpr) = (xl - crate::fmadd32(k, v1l, v2l), xr - crate::fmadd32(k, v1r, v2r));
                let (yl, yr) = match ft { 3 => (hpl, hpr), 5 => (v1l * k, v1r * k), 6 => (v2l + hpl, v2r + hpr), _ => (v2l - hpl, v2r - hpr) };
                sc.mix_l[s] = crate::fmadd32(yl, e, sc.mix_l[s]);
                sc.mix_r[s] = crate::fmadd32(yr, e, sc.mix_r[s]);
            }
        }
        z[0] = z0l; z[1] = z1l; z[4] = z0r; z[5] = z1r;
    }
}

/* the FX rack: run in the patch's order on its summed voices */
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_fx(cp: &CompiledPatch, ver: u64, fx_ver: &mut u64, v: &mut [f64; NP], mac: &[f64; WAVE_MACROS], st: &mut FxState, l: &mut [f32], r: &mut [f32], bpm: f64, fs: f64) {
    // FX knobs take the macros' routes (a rack is shared by every voice, so per-note sources do not reach it)
    if *fx_ver != ver {
        *fx_ver = ver;
        v[P_FX0..P_FX_END].copy_from_slice(&cp.val[P_FX0..P_FX_END]);
    }
    if !cp.fx_routes.is_empty() {
        for d in &cp.fx_dests { v[d.idx as usize] = d.base; }
        for r in &cp.fx_routes {
            let s_val = mac[r.s - SRC_MAC0];
            let x = if r.cv == 0. { s_val } else { mod_curve(s_val, r.cv) };
            let a = match r.ax { Some(ax) if ax >= SRC_MAC0 && ax < SRC_MAC0 + WAVE_MACROS => mac[ax - SRC_MAC0], _ => 1. };
            v[r.d] += (if r.bi { crate::fmadd(x, 2., -1.) } else { x }) * r.amt * if r.ax.is_none() { 1. } else if r.ai { 1. - a } else { a };
        }
        for d in &cp.fx_dests { v[d.idx as usize] = d.denorm(v[d.idx as usize]); }
    }
    for &k in &cp.fx_order {
        let k = k as usize;
        if !cp.fx_active[k] { continue; }
        match k {
            FX_HYPER => fx_hyper(v, st, l, r, fs),
            FX_DIST => fx_dist(cp, v, st, l, r),
            FX_FLANGER => fx_flanger(v, st, l, r, fs),
            FX_PHASER => fx_phaser(v, st, l, r, fs),
            FX_CHORUS => fx_chorus(v, st, l, r, fs),
            FX_DELAY => fx_delay(cp, v, st, l, r, bpm, fs),
            FX_REVERB => fx_reverb(cp, v, st, l, r),
            FX_COMP => fx_comp(v, st, l, r, fs),
            _ => fx_eq(v, st, l, r, fs),
        }
    }
}
type Buf = [f32];
/// Reverb: the room's own (verb.rs), one per patch. Mix keeps the dry full to half way and the wet full from half way.
fn fx_reverb(cp: &CompiledPatch, v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf) {
    let Some(verb) = st.verb.as_mut() else { return };
    let p = &mut st.vp;
    p.0[V_MODE] = cp.verb_mode as f64; p.0[V_COLOR] = cp.verb_color as f64; p.0[V_WET] = 1.; p.0[V_PREDELAY] = v[REVERB_PREDELAY] * 1000.;
    p.0[V_DECAY] = v[REVERB_DECAY]; p.0[V_SIZE] = v[REVERB_SIZE]; p.0[V_ATTACK] = v[REVERB_ATTACK]; p.0[V_EARLY] = v[REVERB_EARLY];
    p.0[V_LATE] = v[REVERB_LATE]; p.0[V_MODDEPTH] = v[REVERB_MOD]; p.0[V_MODRATE] = v[REVERB_RATE]; p.0[V_LOWCUT] = v[REVERB_LOWCUT]; p.0[V_HIGHCUT] = v[REVERB_HIGHCUT];
    if st.verb_fresh { st.verb_fresh = false; verb.clear(p); } else { verb.set(p); }
    let n = l.len();
    st.vl[..n].fill(0.); st.vr[..n].fill(0.);
    verb.process(l, r, &mut st.vl[..n], &mut st.vr[..n], n);
    let mix = v[REVERB_MIX]; let dg = (2. * (1. - mix)).min(1.) as f32; let wg = (2. * mix).min(1.) as f32;
    for s in 0..l.len() { l[s] = l[s] * dg + st.vl[s] * wg; r[s] = r[s] * dg + st.vr[s] * wg; }
}
fn fx_dist(cp: &CompiledPatch, v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf) {
    let dr = v[DIST_DRIVE]; let mix = v[DIST_MIX]; let g = 1. + dr * 30.; let inv = 1. / g.sqrt(); let mode = cp.dist_mode;
    match mode {
        0 => {
            for s in 0..l.len() {
                let xl = l[s] as f64; let yl = crate::fast_tanh(xl * g) * inv; l[s] = crate::fmadd(yl - xl, mix, xl) as f32;
                let xr = r[s] as f64; let yr = crate::fast_tanh(xr * g) * inv; r[s] = crate::fmadd(yr - xr, mix, xr) as f32;
            }
        }
        1 => {
            for s in 0..l.len() {
                let xl = l[s] as f64; let yl = (xl * g).clamp(-1., 1.) * inv; l[s] = crate::fmadd(yl - xl, mix, xl) as f32;
                let xr = r[s] as f64; let yr = (xr * g).clamp(-1., 1.) * inv; r[s] = crate::fmadd(yr - xr, mix, xr) as f32;
            }
        }
        2 => {
            for s in 0..l.len() {
                let xl = l[s] as f64; let yl = crate::fast_sin_rad(xl * g) * inv; l[s] = crate::fmadd(yl - xl, mix, xl) as f32;
                let xr = r[s] as f64; let yr = crate::fast_sin_rad(xr * g) * inv; r[s] = crate::fmadd(yr - xr, mix, xr) as f32;
            }
        }
        _ => {
            let q = crate::fast_exp2(16. - dr * 14.); let inv_q = 1. / q; let hold = 1 + (dr * 16.) as u32;
            for s in 0..l.len() {
                let xl = l[s] as f64; let xr = r[s] as f64;
                st.hc += 1; if st.hc >= hold { st.hc = 0; }
                if st.hc == 0 {
                    st.held[0] = crate::params::js_round(xl * q) * inv_q;
                    st.held[1] = crate::params::js_round(xr * q) * inv_q;
                }
                l[s] = crate::fmadd(st.held[0] - xl, mix, xl) as f32;
                r[s] = crate::fmadd(st.held[1] - xr, mix, xr) as f32;
            }
        }
    }
}
fn fx_chorus(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    let n = l.len();
    let dph = v[CHORUS_RATE] / fs;
    let half_dep = v[CHORUS_DEPTH] * 0.003 * fs;
    let base_mid = 0.012 * fs + half_dep;
    let mix = v[CHORUS_MIX] as f32;
    let dry = 1. - mix * 0.5;
    const M: usize = 4095;
    let [cb_l, cb_r] = &mut st.cb;
    let cb_l: &mut [f32; 4096] = cb_l.as_mut_slice().try_into().unwrap();
    let cb_r: &mut [f32; 4096] = cb_r.as_mut_slice().try_into().unwrap();
    // Quadrature oscillator: sn = sin(2*pi*cph), cs = cos(2*pi*cph) = sin(2*pi*(cph + 0.25))
    let (dsn, dcs) = (crate::fast_sin_turns(dph), crate::fast_cos_turns(dph));
    let (mut sn, mut cs) = (crate::fast_sin_turns(st.cph), crate::fast_cos_turns(st.cph));
    let mut cw = st.cw;
    for s in 0..n {
        let nsn = crate::fmadd(sn, dcs, cs * dsn);
        let ncs = crate::fmadd(cs, dcs, -sn * dsn);
        sn = nsn; cs = ncs;
        let widx = (cw as usize) & M;
        let xl = l[s]; let xr = r[s];
        cb_l[widx] = xl;
        cb_r[widx] = xr;
        let cwf = cw as f64;
        let pl = cwf - crate::fmadd(half_dep, sn, base_mid);
        let il = floor_i64(pl);
        let fl = (pl - il as f64) as f32;
        let i0l = (il as usize) & M;
        let b0l = cb_l[i0l];
        let wl = crate::fmadd32(cb_l[(i0l + 1) & M] - b0l, fl, b0l);
        l[s] = crate::fmadd32(wl, mix, xl * dry);

        let pr = cwf - crate::fmadd(half_dep, cs, base_mid);
        let ir = floor_i64(pr);
        let fr = (pr - ir as f64) as f32;
        let i0r = (ir as usize) & M;
        let b0r = cb_r[i0r];
        let wr = crate::fmadd32(cb_r[(i0r + 1) & M] - b0r, fr, b0r);
        r[s] = crate::fmadd32(wr, mix, xr * dry);
        cw += 1;
    }
    st.cw = cw;
    st.cph = wrap_pos1(st.cph + dph * n as f64);
}
fn fx_delay(cp: &CompiledPatch, v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, bpm: f64, fs: f64) {
    let Some(db) = st.db.as_mut() else { return };
    db.dirty = true;
    let dlen = db.l.len();
    let t = ((if cp.delay_sync != 0. { 60. / bpm * cp.delay_sync } else { v[DELAY_TIME] }) * fs).max(1.).min((dlen - 2) as f64);
    let fb = v[DELAY_FB] as f32; let mix = v[DELAY_MIX] as f32;
    let tone = v[DELAY_TONE];
    if st.d_tone != tone {
        st.d_tone = tone;
        st.d_tc = 1. - crate::fast_exp(-TAU * (0.45 * fs).min(400. * crate::fast_exp2(tone * 5.5)) / fs);
    }
    let tc = st.d_tc as f32;
    let ti = t.floor() as usize;
    let tf = t - ti as f64;
    let (r_off, f) = if tf == 0. { (ti, 0f32) } else { (ti + 1, (1. - tf) as f32) };
    let mut dw = st.dw;
    let mut ri = if dw >= r_off { dw - r_off } else { dw + dlen - r_off };
    let mut dlp0 = st.dlp[0] as f32;
    let mut dlp1 = st.dlp[1] as f32;
    let dbl = &mut db.l;
    let dbr = &mut db.r;
    if cp.ping {
        for s in 0..l.len() {
            let rj = if ri + 1 == dlen { 0 } else { ri + 1 };
            let l0 = dbl[ri]; let r0 = dbr[ri];
            let dl = crate::fmadd32(dbl[rj] - l0, f, l0);
            let dr = crate::fmadd32(dbr[rj] - r0, f, r0);
            dlp0 = crate::fmadd32(dl - dlp0, tc, dlp0);
            dlp1 = crate::fmadd32(dr - dlp1, tc, dlp1);
            let (xl, xr) = (l[s], r[s]);
            dbl[dw] = crate::fmadd32(fb, dlp1, (xl + xr) * 0.5);
            dbr[dw] = fb * dlp0;
            l[s] = crate::fmadd32(dl, mix, xl);
            r[s] = crate::fmadd32(dr, mix, xr);
            dw = if dw + 1 == dlen { 0 } else { dw + 1 };
            ri = rj;
        }
    } else {
        for s in 0..l.len() {
            let rj = if ri + 1 == dlen { 0 } else { ri + 1 };
            let l0 = dbl[ri]; let r0 = dbr[ri];
            let dl = crate::fmadd32(dbl[rj] - l0, f, l0);
            let dr = crate::fmadd32(dbr[rj] - r0, f, r0);
            dlp0 = crate::fmadd32(dl - dlp0, tc, dlp0);
            dlp1 = crate::fmadd32(dr - dlp1, tc, dlp1);
            let (xl, xr) = (l[s], r[s]);
            dbl[dw] = crate::fmadd32(fb, dlp0, xl);
            dbr[dw] = crate::fmadd32(fb, dlp1, xr);
            l[s] = crate::fmadd32(dl, mix, xl);
            r[s] = crate::fmadd32(dr, mix, xr);
            dw = if dw + 1 == dlen { 0 } else { dw + 1 };
            ri = rj;
        }
    }
    st.dw = dw; st.dlp = [dlp0 as f64, dlp1 as f64];
}
fn fx_eq(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    if v[EQ_LOW] == 0. && v[EQ_M1] == 0. && v[EQ_M2] == 0. && v[EQ_HIGH] == 0. { return; }
    const GAINS: [usize; 4] = [EQ_LOW, EQ_M1, EQ_M2, EQ_HIGH];
    let q = |x: f64| (x * 100.).round() as i64;
    let key = [q(v[EQ_LOW]), q(v[EQ_M1]), q(v[EQ_M2]), q(v[EQ_HIGH]), q(v[EQ_LOWF]), q(v[EQ_M1F]), q(v[EQ_M2F]), q(v[EQ_HIGHF]), q(v[EQ_M1Q]), q(v[EQ_M2Q])];
    if key != st.eq_key { st.eq_key = key; st.eqc = eq_coefs(v, fs); }
    for b in 0..4 {
        if v[GAINS[b]] == 0. { continue; }
        let c = st.eqc[b];
        let (zl, zr) = st.eq[2 * b..2 * b + 2].split_at_mut(1);
        for s in 0..l.len() { l[s] = biquad(&c, &mut zl[0], l[s] as f64) as f32; r[s] = biquad(&c, &mut zr[0], r[s] as f64) as f32; }
    }
}
fn fx_comp(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    let th = v[COMP_THRESH]; let ra = v[COMP_RATIO];
    let mk = crate::fast_exp10(v[COMP_GAIN] * 0.05);
    if st.comp_fs != fs {
        st.comp_fs = fs;
        st.comp_at = crate::fast_exp(-1. / (0.005 * fs));
        st.comp_re = crate::fast_exp(-1. / (0.12 * fs));
    }
    let (at, re) = (st.comp_at, st.comp_re);
    let th_lin = crate::fast_exp10(th * 0.05);
    let inv_th = 1. / th_lin;
    let slope = -(1. - 1. / ra);
    let mut e = st.env;
    for s in 0..l.len() {
        let x = (l[s].abs().max(r[s].abs())) as f64;
        e = crate::fmadd(e - x, if x > e { at } else { re }, x);
        let el = e + 1e-9;
        let g = if el > th_lin { crate::fast_exp2(slope * crate::fast_log2(el * inv_th)) * mk } else { mk };
        l[s] = (l[s] as f64 * g) as f32; r[s] = (r[s] as f64 * g) as f32;
    }
    st.env = e;
}
/// Hyper: up to 7 micro-delay voices drifting sharp and flat; Dimension: cross-fed short delays for width
fn fx_hyper(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    let nv = (crate::params::js_round(v[HYPER_VOICES]) as usize).max(1).min(7);
    let inv_fs = 1. / fs;
    let rate_fs = v[HYPER_RATE] * inv_fs; let dep = v[HYPER_DETUNE] * 0.004 * fs; let mix = v[HYPER_MIX]; let dim = v[HYPER_DIM]; const M: i64 = 4095;
    let g_mix = mix / (nv as f64).sqrt();
    let dry = 1. - mix * 0.3;
    let inv_nv = 1. / nv as f64;
    let dim_l = (0.011 + 0.012 * dim) * fs;
    let dim_r = (0.017 + 0.015 * dim) * fs;
    let dim_g = dim * 0.45;
    for s in 0..l.len() {
        let (xl, xr) = (l[s] as f64, r[s] as f64);
        let hw = st.hw;
        st.hb[0][(hw & M) as usize] = xl as f32; st.hb[1][(hw & M) as usize] = xr as f32;
        let (mut wl, mut wr) = (0., 0.);
        for j in 0..nv {
            let jf = j as f64;
            st.hph[j] = wrap_pos1(st.hph[j] + rate_fs * (1. + jf * 0.13));
            let d = (0.006 + 0.0025 * jf) * fs + dep * (0.5 + 0.5 * crate::fast_sin_turns(st.hph[j] + jf * inv_nv));
            let c = j & 1; let p = hw as f64 - d; let i = floor_i64(p); let f = p - i as f64; let bb = &st.hb[c];
            let b0 = bb[(i & M) as usize] as f64; let b1 = bb[((i + 1) & M) as usize] as f64;
            let w = crate::fmadd(b1 - b0, f, b0);
            if c == 1 { wr += w } else { wl += w }
        }
        // wet voices added over the dry, not crossfaded: a short-delay crossfade would comb-cancel the dry
        let mut ol = crate::fmadd(wl, g_mix, xl * dry); let mut or = crate::fmadd(wr, g_mix, xr * dry);
        if dim > 0. {
            let il = floor_i64(hw as f64 - dim_l); let ir = floor_i64(hw as f64 - dim_r);
            ol = crate::fmadd(dim_g, st.hb[1][(il & M) as usize] as f64, ol);
            or = crate::fmadd(dim_g, st.hb[0][(ir & M) as usize] as f64, or);
        }
        l[s] = ol as f32; r[s] = or as f32; st.hw = hw + 1;
    }
}
/// Flanger: a 0.3-6 ms delay swept by an LFO, fed back
fn fx_flanger(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    let dph = v[FLANGER_RATE] / fs; let dep = v[FLANGER_DEPTH]; let fb = v[FLANGER_FB]; let mix = v[FLANGER_MIX]; let dry = 1. - mix * 0.5; let sp = v[FLANGER_SPREAD]; const M: i64 = 1023;
    for s in 0..l.len() {
        st.fph = wrap_pos1(st.fph + dph);
        let fw = st.fw;
        for c in 0..2 {
            let x = if c == 1 { r[s] } else { l[s] } as f64;
            let d = (0.0003 + 0.0057 * dep * (0.5 + 0.5 * crate::fast_sin_turns(st.fph + c as f64 * sp * 0.5))) * fs;
            let p = fw as f64 - d; let i = floor_i64(p); let f = p - i as f64; let bb = &mut st.fbuf[c];
            let b0 = bb[(i & M) as usize] as f64; let b1 = bb[((i + 1) & M) as usize] as f64;
            let w = crate::fmadd(b1 - b0, f, b0);
            bb[(fw & M) as usize] = crate::fmadd(fb, w, x) as f32;
            let o = crate::fmadd(w, mix, x * dry) as f32;
            if c == 1 { r[s] = o } else { l[s] = o }
        }
        st.fw = fw + 1;
    }
}
/// Phaser: six allpass stages per side swept around a centre frequency, with feedback and a stereo phase offset
fn fx_phaser(v: &[f64; NP], st: &mut FxState, l: &mut Buf, r: &mut Buf, fs: f64) {
    let inv_fs = 1. / fs;
    let dph = v[PHASER_RATE] * inv_fs; let dep = v[PHASER_DEPTH]; let f0 = v[PHASER_FREQ]; let fb = v[PHASER_FB]; let mix = v[PHASER_MIX]; let dry = 1. - mix * 0.5; let sp = v[PHASER_SPREAD];
    for s in 0..l.len() {
        st.pph = wrap_pos1(st.pph + dph);
        if s & 7 == 0 {
            for c in 0..2 {
                let fc = (0.45 * fs).min(f0 * crate::fast_exp2(dep * 3. * crate::fast_sin_turns(st.pph + c as f64 * sp * 0.5)));
                let t = crate::fast_tan_turns(0.5 * fc * inv_fs); st.pa[c] = (t - 1.) / (t + 1.);
            }
        }
        for c in 0..2 {
            let x = if c == 1 { r[s] } else { l[s] } as f64;
            let a = st.pa[c];
            let mut y = crate::fmadd(fb, st.pz[c], x);
            for k in 0..6 { let z = c * 6 + k; let o = crate::fmadd(a, y, st.ap[z]); st.ap[z] = crate::fmadd(-a, o, y); y = o; }
            st.pz[c] = y;
            let o = crate::fmadd(y, mix, x * dry) as f32;
            if c == 1 { r[s] = o } else { l[s] = o }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verb::V_WET;
    use crate::{Cmd, Engine, SpaceParams};

    #[test]
    fn svf_f32_stable_at_high_res_and_extreme_cutoffs() {
        let fs = 48_000.0f32;
        for ft in 1..=7u8 {
            for &cut in &[20.0f64, 150.0, 2000.0, 12_000.0, 21_600.0] {
                let mut p = WavePatch::preset("init").unwrap();
                p.osc[0].filter = ft;
                p.set("osc1.pos", 0.667);
                p.set("osc1.uni", 3.0);
                p.set("osc1.cut", cut);
                p.set("osc1.res", 1.0);
                p.set("osc1.famt", if cut < 1000.0 { 0.8 } else { -0.8 });
                p.set("osc1.fa", 0.01);
                p.set("osc1.fd", 0.4);
                p.set("osc1.fs", 0.1);
                let mut e = Engine::new(fs);
                e.set_raw(true);
                let mut sp = SpaceParams::default();
                sp.verb.0[V_WET] = 0.0;
                e.command(Cmd::Space(sp));
                e.command(Cmd::Patch { part: 1, patch: Arc::new(CompiledPatch::new(&p)) });
                e.command(Cmd::Note {
                    at: 0, part: 1, key: 1, midi: 48.0, amp: 0.8, vel: 1.0, pan: 0.0,
                    hold: 1.0, dark: 0.0, sends: Sends::default(),
                });
                let (mut l, mut r) = ([0f32; BLOCK], [0f32; BLOCK]);
                let mut peak = 0f32;
                for _ in 0..750 {
                    e.process(&mut l, &mut r);
                    for &x in l.iter().chain(r.iter()) {
                        assert!(x.is_finite(), "SVF ft={ft} cut={cut} res=1.0 produced non-finite {x}");
                        peak = peak.max(x.abs());
                    }
                }
                assert!(peak < 64.0, "SVF ft={ft} cut={cut} res=1.0 blew up: peak={peak}");
            }
        }
    }

    #[test]
    fn osc_bend_matches_osc_warped_high_accuracy() {
        let mut ta = [0f32; WN + 1];
        let mut tb = [0f32; WN + 1];
        for i in 0..=WN {
            let ph = i as f64 / WN as f64;
            ta[i] = (TAU * ph).sin() as f32;
            tb[i] = (TAU * 2.0 * ph).sin() as f32;
        }
        for &warp in &[-0.65, -0.18, 0.08, 0.35, 0.85] {
            let mut o1 = OscState::default();
            let mut o2 = OscState::default();
            o1.ph[0] = 0.13; o1.ph[1] = 0.57;
            o2.ph[0] = 0.13; o2.ph[1] = 0.57;
            o1.uni_det = [0.994, 1.006, 1., 1., 1., 1., 1., 1.];
            o2.uni_det = o1.uni_det;
            o1.uni_gl = [0.6, 0.4, 0., 0., 0., 0., 0., 0.];
            o1.uni_gr = [0.4, 0.6, 0., 0., 0., 0., 0., 0.];
            o2.uni_gl = o1.uni_gl;
            o2.uni_gr = o1.uni_gr;
            let mut sc1 = Scratch { ol: [0.; WSLICE], or: [0.; WSLICE], mix_l: [0.; WSLICE], mix_r: [0.; WSLICE], bws: [0.; 8] };
            let mut sc2 = Scratch { ol: [0.; WSLICE], or: [0.; WSLICE], mix_l: [0.; WSLICE], mix_r: [0.; WSLICE], bws: [0.; 8] };
            osc_warped(&mut o1, &mut sc1, &ta, &tb, 0.37, 2, false, 220.0, 1.0 / 48000.0, WSLICE, 1, 0, warp, 0.0, 0.0);
            osc_bend(&mut o2, &mut sc2, &ta, &tb, 0.37, 2, false, 220.0, 1.0 / 48000.0, WSLICE, warp);
            let mut max_err = 0f32;
            for s in 0..WSLICE {
                max_err = max_err.max((sc1.ol[s] - sc2.ol[s]).abs()).max((sc1.or[s] - sc2.or[s]).abs());
            }
            assert!(max_err < 2e-4, "warp={warp}: max_err={max_err}");
        }
    }
}
