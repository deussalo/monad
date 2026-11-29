//! The stage's background glow: every sounding part breathes a cloud of light into the ground behind the machine,
//! shaped and coloured by its own spectrum (a plain analyser per part, cogs_dsp::tap).
//!
//! The light lives on the machine, not on the screen: its state is kept over a field of the world (the machine's
//! extent and a margin round it, at a fixed density whatever the camera does), so a zoom or a pan never crops it and
//! parts off screen keep breathing. Each frame the field is drawn onto the screen through the camera.
//!
//! How it is drawn (cheap: the state about as fine as a quarter of the screen's resolution, under everything else):
//! 1. **Emit + trail** (one pass, ping-ponged, RGBA16F): a ripple tank (r height, g velocity: hits launch rings at
//!    each part's rim, held tones keep them breathing, parts damp them inside, the field's edge absorbs), a metaball
//!    potential (b: each part's blob, merging with its neighbours) and which palette colour a place is lit with (a,
//!    from each part's spectrum, mids and highs lifted).
//! 2. **Blur**: a separable gaussian.
//! 3. **To the screen**: the field's light and trail read through the camera (a smooth cubic, so zoomed in past the
//!    field's own pixels the light stays smooth), into buffers at a quarter of the screen's resolution.
//! 4. **Composite**, at full resolution: the waves lit at their crests, the merged blobs' neon contour, and each
//!    part's analyser drawn fresh as a sharp radial trace round its rim; tone-mapped by the peak channel, added over
//!    the ground. Colours come only from the theme's three (`low`, `mid`, `high`; two when mid = high).
//!
//! The look's shaders and knobs live in stage/glow/ (made with the glow_film example's --glow; the ten variations it
//! was chosen from are in /srv/rig/glow-variations). Where half floats can't be drawn to, the plain look
//! (`Shaders::plain`, which keeps no signed state) stands in.
use cogs_sim::World;
use eframe::egui;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub use crate::glow::{Spectra, Tap, BANDS};

/// The most sources drawn at once (the loudest win).
pub const MAX_SRC: usize = 32;

/// The glow's knobs.
#[derive(Clone, Copy, Debug)]
pub struct GlowParams {
    pub on: bool,
    /// The light's buffers are the screen's pixels over this.
    pub downscale: f32,
    /// Seconds for the trail to fall to half.
    pub half_life: f32,
    /// How much of each pixel's light spreads to its neighbours each frame, 0..1.
    pub diffuse: f32,
    /// The swirl's speed, buffer pixels per second, and its scale (pixels per eddy).
    pub swirl: f32,
    pub swirl_scale: f32,
    /// A steady drift, buffer pixels per second (y down): light rising like smoke has y < 0.
    pub drift: [f32; 2],
    /// Light pushed outward from each source, buffer pixels per second.
    pub expand: f32,
    /// The blur's radius, buffer pixels.
    pub blur: f32,
    /// How far a band at full scale throws its light past the part's rim, in part radii.
    pub spread: f32,
    /// Emission strength, and the curve on band levels (above 1: only loud bands show).
    pub gain: f32,
    pub gamma: f32,
    /// A soft glow at the part itself, by its overall level.
    pub core: f32,
    /// The smallest radius a source counts as, in screen points (far out, parts stay visible by their light).
    pub min_r: f32,
    /// The palette, low to high frequency.
    pub low: [f32; 3],
    pub mid: [f32; 3],
    pub high: [f32; 3],
    /// Overall brightness at the composite, and its saturation point (tone mapping).
    pub exposure: f32,
    /// Band smoothing, seconds: rising and falling.
    pub attack: f32,
    pub release: f32,
    /// Blur passes (each a horizontal and a vertical gaussian, the radius growing each time).
    pub blur_passes: u32,
    /// Free knobs for custom shaders: `u_x[0..8]`.
    pub x: [f32; 8],
}
impl Default for GlowParams {
    /// The shipped look's knobs (stage/glow/params.json) over the plain ones.
    fn default() -> Self {
        let mut p = GlowParams::plain();
        if let Ok(j) = serde_json::from_str(include_str!("glow/params.json")) { p.merge_json(&j) }
        p
    }
}
impl GlowParams {
    /// The knobs the plain look (`Shaders::plain`) was made with.
    pub fn plain() -> Self {
        GlowParams {
            on: true, downscale: 4.0, half_life: 0.45, diffuse: 0.35, swirl: 14.0, swirl_scale: 40.0, drift: [0.0, -4.0], expand: 6.0,
            blur: 3.0, spread: 1.6, gain: 0.55, gamma: 1.6, core: 0.25, min_r: 18.0,
            low: [1.0, 0.25, 0.45], mid: [0.25, 0.85, 1.0], high: [0.85, 0.6, 1.0],
            exposure: 1.3, attack: 0.03, release: 0.35, blur_passes: 1, x: [0.; 8],
        }
    }
}

impl GlowParams {
    /// The knobs from JSON (`{"half_life": 0.6, "low": [1, 0.2, 0.4], ...}`), each missing one left as it is.
    /// A theme from THEMES by name (unknown: unchanged).
    pub fn theme(&mut self, name: &str) {
        if let Some((_, j)) = THEMES.iter().find(|(n, _)| *n == name) { if let Ok(v) = serde_json::from_str(j) { self.merge_json(&v) } }
    }
    pub fn merge_json(&mut self, j: &serde_json::Value) {
        let f = |k: &str, v: &mut f32| if let Some(x) = j.get(k).and_then(|x| x.as_f64()) { *v = x as f32 };
        let a = |k: &str, v: &mut [f32]| if let Some(x) = j.get(k).and_then(|x| x.as_array()) { for (d, s) in v.iter_mut().zip(x) { if let Some(s) = s.as_f64() { *d = s as f32 } } };
        if let Some(b) = j.get("on").and_then(|x| x.as_bool()) { self.on = b }
        f("downscale", &mut self.downscale); f("half_life", &mut self.half_life); f("diffuse", &mut self.diffuse);
        f("swirl", &mut self.swirl); f("swirl_scale", &mut self.swirl_scale); a("drift", &mut self.drift); f("expand", &mut self.expand);
        f("blur", &mut self.blur); f("spread", &mut self.spread); f("gain", &mut self.gain); f("gamma", &mut self.gamma);
        f("core", &mut self.core); f("min_r", &mut self.min_r); a("low", &mut self.low); a("mid", &mut self.mid); a("high", &mut self.high);
        f("exposure", &mut self.exposure); f("attack", &mut self.attack); f("release", &mut self.release); a("x", &mut self.x);
        if let Some(n) = j.get("blur_passes").and_then(|x| x.as_u64()) { self.blur_passes = n.min(8) as u32 }
    }
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "on": self.on, "downscale": self.downscale, "half_life": self.half_life, "diffuse": self.diffuse, "swirl": self.swirl,
            "swirl_scale": self.swirl_scale, "drift": self.drift, "expand": self.expand, "blur": self.blur, "blur_passes": self.blur_passes,
            "spread": self.spread, "gain": self.gain, "gamma": self.gamma, "core": self.core, "min_r": self.min_r, "low": self.low, "mid": self.mid,
            "high": self.high, "exposure": self.exposure, "attack": self.attack, "release": self.release, "x": self.x })
    }
}

/// The glow's fragment shaders (GLSL ES 3.00 bodies, without the `#version` line: it and `precision highp float;`
/// are put in front). Replaceable at run time (`GlowLayer::set_shaders`), so a look can be tried without a rebuild.
#[derive(Clone, Debug, PartialEq)]
pub struct Shaders { pub emit: String, pub blur: String, pub comp: String }
impl Default for Shaders {
    fn default() -> Self { Shaders { emit: include_str!("glow/emit.frag").into(), blur: include_str!("glow/blur.frag").into(), comp: include_str!("glow/comp.frag").into() } }
}
impl Shaders {
    /// The first look (a halo per part, trailed and blurred): no signed state, so it works on 8-bit buffers.
    pub fn plain() -> Self { Shaders { emit: FS_EMIT.into(), blur: FS_BLUR.into(), comp: FS_COMP.into() } }
}

/// The glow's themes: name and its palette knobs (merged over the params). The first is the look's own.
pub const THEMES: [(&str, &str); 3] = [
    ("ember", r#"{"low": [1.0, 0.42, 0.16], "mid": [0.16, 0.82, 0.86], "high": [0.72, 0.84, 1.0]}"#),
    ("ice", include_str!("glow/themes/ice.json")),
    ("rose", include_str!("glow/themes/rose.json")),
];

/// One source as drawn this frame, in screen points.
#[derive(Clone, Copy, Debug)]
pub struct Src { pub x: f32, pub y: f32, pub r: f32, pub level: f32, pub bands: [f32; BANDS], pub raw: [f32; BANDS] }

#[derive(Clone, Copy)]
struct Smooth { level: f32, bands: [f32; BANDS], target: Tap, seen: f64 }

/// The stage's glow: fed spectra, it keeps each part's smoothed analyser and paints the layer.
pub struct GlowLayer {
    pub params: GlowParams,
    /// Take the palette from the app's theme whenever it changes (off: the palette is set by hand, as glow_film's
    /// --theme and --glow do).
    pub follow_theme: bool,
    /// Seconds the analyses are held before they show: how far the audio runs ahead of the speaker, so the light
    /// lands with the sound.
    pub delay: f64,
    held: std::collections::VecDeque<(f64, Spectra)>,
    smooth: HashMap<u32, Smooth>,
    seq: u32,
    last_t: Option<f64>,
    gl: Arc<Mutex<Option<GlowGl>>>,
    /// The stretch of the world the light is kept over (x0, y0, x1, y1, world units): the machine and a margin. It
    /// follows the machine (grown when a part leaves it, shrunk when it is far too big), never the camera.
    field: Option<[f64; 4]>,
    shaders: Arc<Shaders>,
    /// Why the glow is not drawing (a shader that would not compile, no framebuffer), once it has tried.
    pub error: Arc<Mutex<Option<String>>>,
}
impl Default for GlowLayer { fn default() -> Self { GlowLayer::new() } }

impl GlowLayer {
    pub fn new() -> Self { GlowLayer { params: GlowParams::default(), follow_theme: true, delay: 0., held: Default::default(), smooth: HashMap::new(), seq: u32::MAX, last_t: None, gl: Arc::new(Mutex::new(None)), field: None, shaders: Arc::new(Shaders::default()), error: Arc::new(Mutex::new(None)) } }
    pub fn shaders(&self) -> &Shaders { &self.shaders }
    /// New shaders: compiled on the next paint.
    pub fn set_shaders(&mut self, s: Shaders) { self.shaders = Arc::new(s) }

    /// The latest analysis (call every frame; the same `seq` again is ignored).
    pub fn feed(&mut self, s: &Spectra, now: f64) {
        if s.seq == self.seq { return }
        self.seq = s.seq;
        if self.held.len() > 64 { self.held.pop_front(); }
        self.held.push_back((now, s.clone()));
    }
    fn release(&mut self, now: f64) {
        while let Some((t, _)) = self.held.front() {
            if now - t < self.delay { break }
            let (t, s) = self.held.pop_front().unwrap();
            self.apply(&s, t + self.delay);
        }
    }
    fn apply(&mut self, s: &Spectra, now: f64) {
        for t in &s.taps {
            let e = self.smooth.entry(t.id).or_insert(Smooth { level: 0., bands: [0.; BANDS], target: *t, seen: now });
            e.target = *t; e.seen = now;
        }
        // a tap the audio no longer reports has gone quiet
        for (id, e) in self.smooth.iter_mut() {
            if !s.taps.iter().any(|t| t.id == *id) { e.target.level = 0.; e.target.bands = [0.; BANDS]; }
        }
    }

    fn step(&mut self, now: f64) {
        self.release(now);
        let dt = self.last_t.map_or(1. / 60., |t| (now - t).clamp(0., 0.1)) as f32;
        self.last_t = Some(now);
        let (ka, kr) = (1. - (-dt / self.params.attack.max(1e-3)).exp(), 1. - (-dt / self.params.release.max(1e-3)).exp());
        let ease = |v: &mut f32, t: f32| { *v += (t - *v) * if t > *v { ka } else { kr } };
        for e in self.smooth.values_mut() {
            ease(&mut e.level, e.target.level);
            for (b, t) in e.bands.iter_mut().zip(e.target.bands) { ease(b, t) }
        }
        self.smooth.retain(|_, e| e.level > 1e-3 || e.target.level > 0. || now - e.seen < 2.);
    }

    /// Where each part sounds from and how big it is, in world units: the disc a reader reads, a deck under its stylus, a
    /// pad, a box, a string.
    pub fn place(w: &World, id: u32) -> Option<(f64, f64, f64)> {
        // a deck's stylus: the record it plays
        if let Some((c, _)) = cogs_sim::stylus_of(id) {
            let c = w.cog(c)?;
            return Some((c.x, c.y, c.radius()));
        }
        if let Some(r) = w.readers.iter().find(|r| r.id == id) {
            if let Some(ci) = r.on.and_then(|c| w.cog_ix(c)) { let c = &w.cogs[ci]; return Some((c.x, c.y, c.radius())) }
            let l = ((r.x2 - r.x1).hypot(r.y2 - r.y1) / 2.).max(8.);
            return Some(((r.x1 + r.x2) / 2., (r.y1 + r.y2) / 2., l));
        }
        if let Some(p) = w.pads.iter().find(|p| p.id == id) { return Some((p.x, p.y, p.r)) }
        if let Some(p) = w.pits.iter().find(|p| p.id == id) { return Some((p.x, p.y, p.w.max(p.h) / 2.)) }
        if let Some(s) = w.strings.iter().find(|s| s.id == id) { return Some(((s.x1 + s.x2) / 2., (s.y1 + s.y2) / 2., ((s.x2 - s.x1).hypot(s.y2 - s.y1) / 2.).max(8.))) }
        None
    }

    /// The field for this frame: the machine with a margin, kept while the machine stays well inside it and it is not
    /// far bigger than needed (so it seldom changes: each change carries the light over). No machine: what is shown.
    fn field_for(&mut self, w: &World, rect: egui::Rect, s: f64, ox: f64, oy: f64) -> [f64; 4] {
        let Some((cx, cy, bw, bh)) = super::bounds(w) else {
            let f = [(rect.left() as f64 - ox) / s, (rect.top() as f64 - oy) / s, (rect.right() as f64 - ox) / s, (rect.bottom() as f64 - oy) / s];
            return *self.field.get_or_insert(f);
        };
        let span = bw.max(bh);
        let around = |m: f64| [cx - bw / 2. - m, cy - bh / 2. - m, cx + bw / 2. + m, cy + bh / 2. + m];
        let area = |f: &[f64; 4]| (f[2] - f[0]) * (f[3] - f[1]);
        let (inner, outer) = (around(0.1 * span + 40.), around(0.3 * span + 100.));
        let keep = self.field.map_or(false, |f| f[0] <= inner[0] && f[1] <= inner[1] && f[2] >= inner[2] && f[3] >= inner[3] && area(&f) <= 4. * area(&outer));
        if !keep { self.field = Some(outer) }
        self.field.unwrap()
    }

    /// Paint the layer into `rect` (call right after the ground, before the parts). `s`, `ox`, `oy`: the stage's
    /// world-to-screen transform (screen = world × s + o, in points); `now` the egui time, seconds.
    pub fn paint(&mut self, painter: &egui::Painter, rect: egui::Rect, w: &World, s: f64, ox: f64, oy: f64, now: f64) {
        self.step(now);
        if !self.params.on { return }
        // merge taps that sound from the same physical place (e.g. several drum readers on one disc, or styluses on
        // one deck) so the disc wears one combined waveform instead of overlapping rings
        let mut srcs: Vec<Src> = Vec::new();
        for (id, e) in &self.smooth {
            let Some((x, y, r)) = Self::place(w, *id) else { continue };
            let (sx, sy, sr) = ((x * s + ox) as f32, (y * s + oy) as f32, ((r * s) as f32).max(self.params.min_r));
            if let Some(m) = srcs.iter_mut().find(|q| (q.x - sx).abs() < 0.5 && (q.y - sy).abs() < 0.5 && (q.r - sr).abs() < 0.5) {
                m.level = m.level.max(e.level);
                for (d, v) in m.bands.iter_mut().zip(e.bands) { *d = d.max(v); }
                for (d, v) in m.raw.iter_mut().zip(e.target.bands) { *d = d.max(v); }
            } else {
                srcs.push(Src { x: sx, y: sy, r: sr, level: e.level, bands: e.bands, raw: e.target.bands });
            }
        }
        srcs.sort_by(|a, b| b.level.partial_cmp(&a.level).unwrap_or(std::cmp::Ordering::Equal));
        srcs.truncate(MAX_SRC);
        let field = self.field_for(w, rect, s, ox, oy);
        let frame = Frame { srcs, p: self.params, t: now as f32, origin: rect.min, view: (s as f32, ox as f32, oy as f32), field };
        let (gl, shaders, err) = (self.gl.clone(), self.shaders.clone(), self.error.clone());
        let cb = egui_glow::CallbackFn::new(move |info, painter| {
            let Ok(mut g) = gl.lock() else { return };
            let ctx = painter.gl();
            if g.as_ref().map_or(true, |g| *g.shaders != *shaders) {
                if let Some(old) = g.take() { unsafe { old.destroy(ctx) } }
                let ng = unsafe { GlowGl::new(ctx, shaders.clone()) };
                if let Ok(mut e) = err.lock() { *e = ng.error.clone() }
                *g = Some(ng);
            }
            if let Some(g) = g.as_mut() {
                unsafe { g.draw(ctx, &info, &frame, painter.intermediate_fbo()) }
                if g.error.is_some() { if let Ok(mut e) = err.lock() { if e.is_none() { *e = g.error.clone() } } }
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }
}

struct Frame { srcs: Vec<Src>, p: GlowParams, t: f32, origin: egui::Pos2,
    /// the stage's world-to-screen transform (scale, offset x, y): where the field is on the screen
    view: (f32, f32, f32),
    /// the world the light is kept over (x0, y0, x1, y1)
    field: [f64; 4] }

const VS: &str = r#"
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

/// Emit + trail: last frame's light moved, spread, faded, plus each source's analyser.
///
/// What every pass is given (declare what you use; unused uniforms are fine):
/// - `v_uv` 0..1 over the buffer (y up); `u_size` the buffer in pixels; `u_t` seconds, `u_dt` this frame's seconds;
///   `u_scale` buffer pixels per world unit (multiply speeds and sizes by it to keep them to the machine). Emit and
///   blur run over the field (the machine's stretch of the world, whatever the camera shows: `u_scale` is the
///   field's density, steady); comp runs over the screen (`u_scale` there is the camera's zoom).
/// - emit only: `u_prev` (last frame's trail), `u_bands` (BANDS × 32 texture: row i = source i, x = band low..high,
///   `.r` smoothed level, `.g` the raw latest analysis, both 0..1, dB-scaled), `u_n` sources, `u_src[i]` =
///   (x, y, radius in buffer pixels, overall level 0..1), and the knobs: `u_fade` (this frame's trail multiplier from
///   half_life), `u_diffuse`, `u_swirl`, `u_swirl_scale`, `u_drift`, `u_expand`, `u_spread`, `u_gain`, `u_gamma`,
///   `u_core`, `u_low`/`u_mid`/`u_high` (palette), `u_x[8]` (free knobs)
/// - blur: `u_src` (the image), `u_step` (one tap's offset in uv), `u_pass` (0-based), `u_x[8]`
/// - comp: `u_light` (the blurred light; plain looks may call it `u_src`, it is texture unit 0), `u_trail` (the unblurred trail), `u_exposure`, `u_x[8]`, and as emit has them
///   `u_bands`, `u_n`, `u_src[i]` (buffer pixels: `v_uv * u_size` is this pixel there), `u_low`/`u_mid`/`u_high`,
///   `u_gain`, `u_gamma`, `u_spread`, `u_core`. Comp runs at the screen's full resolution, so lines drawn here are
///   sharp. Its output is added (ONE, ONE) over the stage's ground: alpha is ignored.
const FS_EMIT: &str = r#"
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_prev;
uniform sampler2D u_bands;
uniform vec2 u_size;
uniform int u_n;
uniform vec4 u_src[32];
uniform float u_t, u_dt, u_fade, u_diffuse, u_swirl, u_swirl_scale, u_expand, u_spread, u_gain, u_gamma, u_core;
uniform vec2 u_drift;
uniform vec3 u_low, u_mid, u_high;
uniform float u_x[8];
const float TAU = 6.2831853;
vec3 pal(float f) { return f < 0.5 ? mix(u_low, u_mid, f * 2.0) : mix(u_mid, u_high, f * 2.0 - 1.0); }
// a smooth, divergence-free swirl: the curl of a few travelling sines
vec2 swirl(vec2 p) {
    float t = u_t * 0.15;
    vec2 q = p / u_swirl_scale;
    float dx = cos(q.y * 1.3 + t) * 1.3 + cos(q.y * 2.7 - t * 1.7 + q.x * 0.6) * 0.8;
    float dy = -cos(q.x * 1.1 - t * 1.2) * 1.1 - cos(q.x * 2.3 + t * 0.9 + q.y * 0.5) * 0.9;
    return vec2(dx, dy) * 0.5;
}
void main() {
    vec2 px = v_uv * u_size;
    // the flow at this pixel: swirl, drift, and away from the nearest loud source
    vec2 vel = swirl(px) * u_swirl + u_drift;
    for (int i = 0; i < 32; i++) {
        if (i >= u_n) break;
        vec4 s = u_src[i];
        vec2 d = px - s.xy; float l = length(d) + 1e-3;
        vel += d / l * u_expand * s.w * exp(-l / (s.z * 3.0));
    }
    vec2 from = (px - vel * u_dt) / u_size;
    vec2 tx = 1.0 / u_size;
    vec3 c = texture(u_prev, from).rgb;
    vec3 nb = (texture(u_prev, from + vec2(tx.x, 0.0)).rgb + texture(u_prev, from - vec2(tx.x, 0.0)).rgb
             + texture(u_prev, from + vec2(0.0, tx.y)).rgb + texture(u_prev, from - vec2(0.0, tx.y)).rgb) * 0.25;
    c = mix(c, nb, u_diffuse);
    c = max(c * u_fade - 0.6 / 255.0, 0.0);
    vec3 e = vec3(0.0);
    for (int i = 0; i < 32; i++) {
        if (i >= u_n) break;
        vec4 s = u_src[i];
        vec2 d = px - s.xy;
        float dist = length(d);
        float reach = s.z * (1.0 + u_spread);
        if (dist > reach * 1.2) continue;
        // the angle picks the band: low at the bottom, high at the top, the same both sides
        float a = atan(d.x, -d.y);
        float f = abs(a) / 3.1415927;
        float row = (float(i) + 0.5) / 32.0;
        float m = pow(texture(u_bands, vec2(f, row)).r, u_gamma);
        float edge = s.z * (0.85 + u_spread * m);
        float t = (dist - s.z * 0.6) / max(edge - s.z * 0.6, 1.0);
        float k = m * (1.0 - smoothstep(0.0, 1.0, t)) * step(0.0, t + 0.4);
        e += pal(f) * k * u_gain;
        e += mix(u_low, u_mid, 0.5) * u_core * s.w * exp(-dist / s.z * 1.5);
    }
    o = vec4(c + e * u_dt * 60.0 * 0.12, 1.0);
}
"#;

/// One buffer read through another's place: each pixel takes the source at `v_uv * u_a + u_b` (the source's uv),
/// nothing outside it. `u_cubic` reads it through a cubic B-spline (smooth to its second derivative, so comp's
/// ripple relief and crests stay smooth when the field's pixels are bigger than the screen's); else bilinear.
/// `u_edge`: the source's last pixels fade out (the field's edge onto the screen), none when 0.
/// Carries the trail to a new field, and puts the field on the screen.
const FS_MAP: &str = r#"
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_src;
uniform vec2 u_a, u_b;
uniform vec2 u_wave_step;
uniform int u_cubic;
uniform float u_edge;
vec4 w3(float v) {
    vec4 n = vec4(1.0, 2.0, 3.0, 4.0) - v;
    vec4 s = n * n * n;
    float x = s.x, y = s.y - 4.0 * s.x, z = s.z - 4.0 * s.y + 6.0 * s.x;
    return vec4(x, y, z, 6.0 - x - y - z) * (1.0 / 6.0);
}
vec4 cubic(vec2 uv) {
    vec2 ts = vec2(textureSize(u_src, 0));
    vec2 p = uv * ts - 0.5;
    vec2 f = fract(p);
    p -= f;
    vec4 xc = w3(f.x), yc = w3(f.y);
    vec4 c = p.xxyy + vec2(-0.5, 1.5).xyxy;
    vec4 s = vec4(xc.xz + xc.yw, yc.xz + yc.yw);
    vec4 off = (c + vec4(xc.yw, yc.yw) / s) / ts.xxyy;
    vec4 a = texture(u_src, off.xz), b = texture(u_src, off.yz), d = texture(u_src, off.xw), e = texture(u_src, off.yw);
    float sx = s.x / (s.x + s.y), sy = s.z / (s.z + s.w);
    return mix(mix(e, d, sx), mix(b, a, sx), sy);
}
vec4 sample_faded(vec2 q, vec2 ts) {
    if (q.x < 0.0 || q.y < 0.0 || q.x > 1.0 || q.y > 1.0) return vec4(0.0);
    vec4 v = u_cubic != 0 ? cubic(q) : texture(u_src, q);
    // faded out over the source's last u_edge pixels, so its edge is never a line (comp lights a sudden step)
    vec2 e = min(q, 1.0 - q) * ts;
    return v * smoothstep(0.0, max(u_edge, 1e-3), min(e.x, e.y));
}
void main() {
    vec2 q = v_uv * u_a + u_b;
    vec2 ts = vec2(textureSize(u_src, 0));
    o = sample_faded(q, ts);
    if (u_wave_step.x > 0.0) {
        if (q.x < -u_wave_step.x || q.y < -u_wave_step.y || q.x > 1.0 + u_wave_step.x || q.y > 1.0 + u_wave_step.y) {
            o.g = 0.0;
        } else {
            float hr = sample_faded(q + vec2(u_wave_step.x, 0.0), ts).r;
            float hl = sample_faded(q - vec2(u_wave_step.x, 0.0), ts).r;
            float hu = sample_faded(q + vec2(0.0, u_wave_step.y), ts).r;
            float hd = sample_faded(q - vec2(0.0, u_wave_step.y), ts).r;
            float lap = hr + hl + hu + hd - 4.0 * o.r;
            float relief = max(dot(vec2(hr - hl, hu - hd) * 0.5, vec2(-0.7071, 0.7071)), 0.0) * 2.0;
            o.g = max(o.r, 0.0) * 5.0 + max(-lap, 0.0) * 25.0 + relief;
        }
    }
}
"#;

const FS_BLUR: &str = r#"
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_src;
uniform vec2 u_step;
uniform int u_pass;
uniform float u_x[8];
void main() {
    vec3 c = texture(u_src, v_uv).rgb * 0.227027;
    c += (texture(u_src, v_uv + u_step * 1.384615).rgb + texture(u_src, v_uv - u_step * 1.384615).rgb) * 0.316216;
    c += (texture(u_src, v_uv + u_step * 3.230769).rgb + texture(u_src, v_uv - u_step * 3.230769).rgb) * 0.070270;
    o = vec4(c, 1.0);
}
"#;

const FS_COMP: &str = r#"
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_src;
uniform float u_exposure;
uniform float u_x[8];
void main() {
    vec3 c = texture(u_src, v_uv).rgb * u_exposure;
    c = 1.0 - exp(-c);
    o = vec4(c, 1.0);
}
"#;

struct Target { tex: glow::Texture, fbo: glow::Framebuffer }

#[derive(Default)]
struct CommonLocs {
    u_scale: Option<glow::UniformLocation>,
    u_size: Option<glow::UniformLocation>,
    u_t: Option<glow::UniformLocation>,
    u_dt: Option<glow::UniformLocation>,
}
impl CommonLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        CommonLocs {
            u_scale: gl.get_uniform_location(p, "u_scale"),
            u_size: gl.get_uniform_location(p, "u_size"),
            u_t: gl.get_uniform_location(p, "u_t"),
            u_dt: gl.get_uniform_location(p, "u_dt"),
        }
    }
    unsafe fn set(&self, gl: &glow::Context, w: i32, h: i32, t: f32, dt: f32, scale: f32) {
        if self.u_scale.is_some() { gl.uniform_1_f32(self.u_scale.as_ref(), scale); }
        if self.u_size.is_some() { gl.uniform_2_f32(self.u_size.as_ref(), w as f32, h as f32); }
        if self.u_t.is_some() { gl.uniform_1_f32(self.u_t.as_ref(), t); }
        if self.u_dt.is_some() { gl.uniform_1_f32(self.u_dt.as_ref(), dt); }
    }
}

#[derive(Default)]
struct EmitLocs {
    common: CommonLocs,
    u_prev: Option<glow::UniformLocation>,
    u_bands: Option<glow::UniformLocation>,
    u_n: Option<glow::UniformLocation>,
    u_src: Option<glow::UniformLocation>,
    u_spec: Option<glow::UniformLocation>,
    u_fade: Option<glow::UniformLocation>,
    u_diffuse: Option<glow::UniformLocation>,
    u_swirl: Option<glow::UniformLocation>,
    u_swirl_scale: Option<glow::UniformLocation>,
    u_drift: Option<glow::UniformLocation>,
    u_expand: Option<glow::UniformLocation>,
    u_spread: Option<glow::UniformLocation>,
    u_gain: Option<glow::UniformLocation>,
    u_gamma: Option<glow::UniformLocation>,
    u_core: Option<glow::UniformLocation>,
    u_low: Option<glow::UniformLocation>,
    u_mid: Option<glow::UniformLocation>,
    u_high: Option<glow::UniformLocation>,
    u_x: Option<glow::UniformLocation>,
}
impl EmitLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |n: &str| gl.get_uniform_location(p, n);
        EmitLocs {
            common: CommonLocs::load(gl, p),
            u_prev: u("u_prev"), u_bands: u("u_bands"), u_n: u("u_n"), u_src: u("u_src"), u_spec: u("u_spec"),
            u_fade: u("u_fade"), u_diffuse: u("u_diffuse"), u_swirl: u("u_swirl"), u_swirl_scale: u("u_swirl_scale"),
            u_drift: u("u_drift"), u_expand: u("u_expand"), u_spread: u("u_spread"), u_gain: u("u_gain"),
            u_gamma: u("u_gamma"), u_core: u("u_core"), u_low: u("u_low"), u_mid: u("u_mid"), u_high: u("u_high"),
            u_x: u("u_x"),
        }
    }
}

#[derive(Default)]
struct BlurLocs {
    common: CommonLocs,
    u_src: Option<glow::UniformLocation>,
    u_step: Option<glow::UniformLocation>,
    u_pass: Option<glow::UniformLocation>,
    u_x: Option<glow::UniformLocation>,
}
impl BlurLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |n: &str| gl.get_uniform_location(p, n);
        BlurLocs { common: CommonLocs::load(gl, p), u_src: u("u_src"), u_step: u("u_step"), u_pass: u("u_pass"), u_x: u("u_x") }
    }
}

/// Width of the 1D angular lookup texture for comp.frag's EQ trace (covers up to k=48 harmonic at >10.6 samples/cycle).
const TRACE_N: usize = 512;

/// IEEE 754 binary16 conversion (always finite, clamping overflow to +/-65504 and NaN to 0).
#[inline]
fn f32_to_f16(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 255 {
        return if mant != 0 { 0 } else { sign | 0x7bff };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7bff;
    }
    if e <= 0 {
        if e < -10 { return sign; }
        let m = (mant | 0x0080_0000) >> (14 - e);
        return sign | m as u16;
    }
    let h = sign | ((e as u16) << 10) | ((mant >> 13) as u16);
    let round = (mant & 0x1fff) > 0x1000 || ((mant & 0x1fff) == 0x1000 && (h & 1) != 0);
    if round && (h & 0x7fff) < 0x7bff { h + 1 } else { h }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Default)]
struct CompLocs {
    common: CommonLocs,
    u_light: Option<glow::UniformLocation>,
    u_trail: Option<glow::UniformLocation>,
    u_bands: Option<glow::UniformLocation>,
    u_trace: Option<glow::UniformLocation>,
    u_tbox: Option<glow::UniformLocation>,
    u_n: Option<glow::UniformLocation>,
    u_src: Option<glow::UniformLocation>,
    u_cinfo: Option<glow::UniformLocation>,
    u_exposure: Option<glow::UniformLocation>,
    u_x: Option<glow::UniformLocation>,
    u_low: Option<glow::UniformLocation>,
    u_mid: Option<glow::UniformLocation>,
    u_high: Option<glow::UniformLocation>,
    u_gain: Option<glow::UniformLocation>,
    u_gamma: Option<glow::UniformLocation>,
    u_spread: Option<glow::UniformLocation>,
    u_core: Option<glow::UniformLocation>,
}
impl CompLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |n: &str| gl.get_uniform_location(p, n);
        CompLocs {
            common: CommonLocs::load(gl, p),
            u_light: u("u_light"), u_trail: u("u_trail"), u_bands: u("u_bands"), u_trace: u("u_trace"), u_tbox: u("u_tbox"),
            u_n: u("u_n"), u_src: u("u_src"), u_cinfo: u("u_cinfo"),
            u_exposure: u("u_exposure"), u_x: u("u_x"),
            u_low: u("u_low"), u_mid: u("u_mid"), u_high: u("u_high"),
            u_gain: u("u_gain"), u_gamma: u("u_gamma"), u_spread: u("u_spread"), u_core: u("u_core"),
        }
    }
}

#[derive(Default)]
struct MapLocs {
    u_src: Option<glow::UniformLocation>,
    u_a: Option<glow::UniformLocation>,
    u_b: Option<glow::UniformLocation>,
    u_wave_step: Option<glow::UniformLocation>,
    u_cubic: Option<glow::UniformLocation>,
    u_edge: Option<glow::UniformLocation>,
}
impl MapLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |n: &str| gl.get_uniform_location(p, n);
        MapLocs { u_src: u("u_src"), u_a: u("u_a"), u_b: u("u_b"), u_wave_step: u("u_wave_step"), u_cubic: u("u_cubic"), u_edge: u("u_edge") }
    }
}

/// Match GL_LINEAR + GL_CLAMP_TO_EDGE sampling along a `BANDS`-wide row on the CPU.
#[inline]
fn sample_band(a: &[f32; BANDS], x: f32) -> f32 {
    let u = (x.clamp(0., 1.) * BANDS as f32 - 0.5).clamp(0., (BANDS - 1) as f32);
    let i0 = u.floor() as usize;
    let i1 = (i0 + 1).min(BANDS - 1);
    let f = u - i0 as f32;
    a[i0] * (1. - f) + a[i1] * f
}

struct GlowGl {
    ok: bool,
    shaders: Arc<Shaders>,
    error: Option<String>,
    vao: Option<glow::VertexArray>,
    emit: Option<glow::Program>,
    blur: Option<glow::Program>,
    comp: Option<glow::Program>,
    map: Option<glow::Program>,
    emit_l: EmitLocs,
    blur_l: BlurLocs,
    comp_l: CompLocs,
    map_l: MapLocs,
    /// the plain look stands in (no half floats)
    plain: bool,
    bands: Option<glow::Texture>,
    /// 512 x MAX_SRC RGBA16F 1D angular EQ trace LUT uploaded each frame when comp reads u_trace
    trace: Option<glow::Texture>,
    trace_buf: Vec<u16>,
    /// over the field: trail ping-pong, then two blur targets
    tg: Vec<Target>,
    cur: usize,
    /// the field's buffers: its corner (x0, and y1: buffers are y up), density (pixels per world unit), size
    geo: Option<(f64, f64, f64, i32, i32)>,
    /// over the screen: the blurred light (and, only if a custom comp shader reads `u_trail`, the unblurred trail)
    sc: Vec<Target>,
    size: (i32, i32),
    half: bool,
    last_t: Option<f32>,
    /// the frame time smoothed: the step the trail advances by
    dt_smooth: Option<f32>,
}

unsafe fn program(gl: &glow::Context, fs: &str) -> Result<glow::Program, String> {
    let ver = egui_glow::ShaderVersion::get(gl);
    if !ver.is_new_shader_interface() { return Err("no GLSL 3".into()) }
    let head = format!("{}\nprecision highp float;\n", ver.version_declaration());
    let p = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, fs)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, &format!("{head}{src}"));
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) { return Err(gl.get_shader_info_log(s)) }
        gl.attach_shader(p, s);
        shaders.push(s);
    }
    gl.link_program(p);
    if !gl.get_program_link_status(p) { return Err(gl.get_program_info_log(p)) }
    for s in shaders { gl.detach_shader(p, s); gl.delete_shader(s); }
    Ok(p)
}

impl GlowGl {
    unsafe fn destroy(self, gl: &glow::Context) {
        for p in [self.emit, self.blur, self.comp, self.map].into_iter().flatten() { gl.delete_program(p) }
        if let Some(v) = self.vao { gl.delete_vertex_array(v) }
        if let Some(t) = self.bands { gl.delete_texture(t) }
        if let Some(t) = self.trace { gl.delete_texture(t) }
        for t in self.tg.into_iter().chain(self.sc) { gl.delete_texture(t.tex); gl.delete_framebuffer(t.fbo); }
    }
    unsafe fn new(gl: &glow::Context, shaders: Arc<Shaders>) -> Self {
        let mut g = GlowGl {
            ok: false, shaders: shaders.clone(), error: None, vao: None, map: None, plain: false,
            emit: None, blur: None, comp: None,
            emit_l: EmitLocs::default(), blur_l: BlurLocs::default(), comp_l: CompLocs::default(), map_l: MapLocs::default(),
            bands: None, trace: None, trace_buf: vec![0u16; 4 * TRACE_N * MAX_SRC], tg: Vec::new(), cur: 0, geo: None, sc: Vec::new(), size: (0, 0),
            half: std::env::var_os("COGS_GLOW_BYTES").is_none(), last_t: None, dt_smooth: None,
        };
        let r = (|| -> Result<(), String> {
            let pe = program(gl, &shaders.emit).map_err(|e| format!("emit: {e}"))?;
            let pb = program(gl, &shaders.blur).map_err(|e| format!("blur: {e}"))?;
            let pc = program(gl, &shaders.comp).map_err(|e| format!("comp: {e}"))?;
            let pm = program(gl, FS_MAP).map_err(|e| format!("map: {e}"))?;
            g.emit_l = EmitLocs::load(gl, pe);
            g.blur_l = BlurLocs::load(gl, pb);
            g.comp_l = CompLocs::load(gl, pc);
            g.map_l = MapLocs::load(gl, pm);
            g.emit = Some(pe); g.blur = Some(pb); g.comp = Some(pc); g.map = Some(pm);
            g.vao = Some(gl.create_vertex_array()?);
            let t = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            // Allocate once at init; per-frame updates use tex_sub_image_2d without reallocating storage.
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let zero = [0u8; 2 * BANDS * MAX_SRC];
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RG8 as i32, BANDS as i32, MAX_SRC as i32, 0, glow::RG, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&zero)));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            g.bands = Some(t);
            // 1D angular trace LUT (512 x MAX_SRC RGBA16F, REPEAT along angle S, CLAMP along source row T).
            let tr = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tr));
            for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::REPEAT), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            let zbytes = std::slice::from_raw_parts(g.trace_buf.as_ptr() as *const u8, g.trace_buf.len() * 2);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA16F as i32, TRACE_N as i32, MAX_SRC as i32, 0, glow::RGBA, glow::HALF_FLOAT, glow::PixelUnpackData::Slice(Some(zbytes)));
            g.trace = Some(tr);
            Ok(())
        })();
        match r { Ok(()) => g.ok = true, Err(e) => { log::warn!("glow off: {e}"); g.error = Some(e) } }
        g
    }

    /// n cleared buffers of w × h: half floats where they can be drawn to (smooth, long trails), else bytes (and from
    /// then on bytes). None: no framebuffer at all, the glow goes off.
    unsafe fn targets(&mut self, gl: &glow::Context, w: i32, h: i32, n: usize) -> Option<Vec<Target>> {
        for half in [self.half, false] {
            let mut out = Vec::new();
            let mut good = true;
            for _ in 0..n {
                let (Ok(tex), Ok(fbo)) = (gl.create_texture(), gl.create_framebuffer()) else { good = false; break };
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                if half { gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA16F as i32, w, h, 0, glow::RGBA, glow::HALF_FLOAT, glow::PixelUnpackData::Slice(None)) }
                else { gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None)) }
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
                let st = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.clear_color(0., 0., 0., 1.); gl.clear(glow::COLOR_BUFFER_BIT);
                out.push(Target { tex, fbo });
                if st != glow::FRAMEBUFFER_COMPLETE { good = false; break }
            }
            if good { self.half = half; return Some(out) }
            for t in out { gl.delete_texture(t.tex); gl.delete_framebuffer(t.fbo); }
            if !half { break }
        }
        self.ok = false;
        self.error = Some("no framebuffer".into());
        log::warn!("glow off: no framebuffer");
        None
    }

    /// Read `src` into `to` (w × h) through the map: `to`'s uv × a + b is `src`'s uv.
    unsafe fn map_into(&self, gl: &glow::Context, src: glow::Texture, to: glow::Framebuffer, w: i32, h: i32, a: [f32; 2], b: [f32; 2], wave_step: [f32; 2], cubic: bool, edge: f32) {
        let pm = self.map.unwrap();
        let ml = &self.map_l;
        gl.viewport(0, 0, w, h);
        gl.use_program(Some(pm));
        if ml.u_src.is_some() { gl.uniform_1_i32(ml.u_src.as_ref(), 0); }
        if ml.u_a.is_some() { gl.uniform_2_f32(ml.u_a.as_ref(), a[0], a[1]); }
        if ml.u_b.is_some() { gl.uniform_2_f32(ml.u_b.as_ref(), b[0], b[1]); }
        if ml.u_wave_step.is_some() { gl.uniform_2_f32(ml.u_wave_step.as_ref(), wave_step[0], wave_step[1]); }
        if ml.u_cubic.is_some() { gl.uniform_1_i32(ml.u_cubic.as_ref(), cubic as i32); }
        if ml.u_edge.is_some() { gl.uniform_1_f32(ml.u_edge.as_ref(), edge); }
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(src));
        self.pass(gl, pm, Some(to));
    }

    unsafe fn pass(&self, gl: &glow::Context, prog: glow::Program, to: Option<glow::Framebuffer>) {
        gl.bind_framebuffer(glow::FRAMEBUFFER, to);
        gl.use_program(Some(prog));
        gl.bind_vertex_array(self.vao);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }

    unsafe fn draw(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo, f: &Frame, screen_fbo: Option<glow::Framebuffer>) {
        if !self.ok { return }
        let vp = info.viewport_in_pixels();
        let ppp = info.pixels_per_point;
        let p = &f.p;
        let (w, h) = (((vp.width_px as f32) / p.downscale).ceil().max(1.) as i32, ((vp.height_px as f32) / p.downscale).ceil().max(1.) as i32);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::BLEND);
        let need_trail = self.comp_l.u_trail.is_some();
        let want_sc = if need_trail { 2 } else { 1 };
        // the screen's buffers
        if self.size != (w, h) || self.sc.len() != want_sc {
            for t in self.sc.drain(..) { gl.delete_texture(t.tex); gl.delete_framebuffer(t.fbo); }
            let Some(sc) = self.targets(gl, w, h, want_sc) else { return };
            self.sc = sc;
            self.size = (w, h);
        }
        let k = ppp / p.downscale;
        // the field's buffers: about twice the screen's pixels over it (as fine as the screen's own when the machine
        // fills it), stepped by quarter octaves so a part moved a little changes nothing, and never finer than the
        // screen's at twice the zoom
        let fd = f.field;
        // Capped at 180k RGBA16F px (blurred + cubic B-spline upsampled onto screen): ~3x less GPU fill on Retina/HiDPI.
        let budget = (2. * (w as f64) * (h as f64)).clamp(40_000., 180_000.);
        let dens = (budget / ((fd[2] - fd[0]) * (fd[3] - fd[1])).max(1.)).sqrt().min(2. * k as f64);
        let dens = 2f64.powf((dens.log2() * 4.).floor() / 4.);
        let (fw, fh) = ((((fd[2] - fd[0]) * dens).ceil() as i32).clamp(1, 4096), (((fd[3] - fd[1]) * dens).ceil() as i32).clamp(1, 4096));
        let geo = (fd[0], fd[3], dens, fw, fh);
        if self.geo != Some(geo) || self.tg.is_empty() {
            let Some(nt) = self.targets(gl, fw, fh, 4) else { return };
            // the light so far carried to the new field (a part moved out of it, or the machine much smaller)
            if let (Some((x0, y1, d0, w0, h0)), false) = (self.geo, self.tg.is_empty()) {
                let a = [((fw as f64 / dens) * d0 / w0 as f64) as f32, ((fh as f64 / dens) * d0 / h0 as f64) as f32];
                let b = [((fd[0] - x0) * d0 / w0 as f64) as f32, ((y1 - fd[3]) * d0 / h0 as f64) as f32];
                self.map_into(gl, self.tg[self.cur].tex, nt[0].fbo, fw, fh, a, b, [0.0, 0.0], false, 0.);
            }
            for t in self.tg.drain(..) { gl.delete_texture(t.tex); gl.delete_framebuffer(t.fbo); }
            self.tg = nt;
            self.cur = 0;
            self.geo = Some(geo);
        }
        // no half floats: the shipped look keeps signed state (waves) that bytes can't hold; the plain look stands in
        if !self.half && !self.plain && *self.shaders != Shaders::plain() {
            self.plain = true;
            let pl = Shaders::plain();
            match (program(gl, &pl.emit), program(gl, &pl.blur), program(gl, &pl.comp)) {
                (Ok(e), Ok(b), Ok(c)) => {
                    self.emit_l = EmitLocs::load(gl, e);
                    self.blur_l = BlurLocs::load(gl, b);
                    self.comp_l = CompLocs::load(gl, c);
                    for p in [self.emit.replace(e), self.blur.replace(b), self.comp.replace(c)].into_iter().flatten() { gl.delete_program(p) }
                    log::warn!("glow: no half-float buffers, the plain look stands in");
                }
                _ => { self.ok = false; self.error = Some("no half floats, and the plain look would not compile".into()); return }
            }
        }
        let raw = self.last_t.map_or(1. / 60., |t| (f.t - t).clamp(0., 0.1));
        self.last_t = Some(f.t);
        // the trail steps by the frame time smoothed over some twenty frames, not each frame's own: the wave is an
        // explicit step run near its limit (the more so zoomed in, as a sheet's framing does), and a step that changes
        // from frame to frame (frames missed now and then, as a phone does with a sheet's widgets to lay out too) pumps
        // it up until the light saturates. Smoothed, it keeps the same speed on average and stays put.
        let s = self.dt_smooth.map_or(raw, |s| s + (raw - s) * 0.05);
        self.dt_smooth = Some(s);
        let dt = if raw > 0. { s } else { 0. };
        // sources in buffer pixels, y up (GL): on the screen's buffers (su, for comp) and on the field's (fu, for
        // emit); their bands as a texture, one row each; plus per-source spectral constants precomputed on CPU.
        let (sc, ox, oy) = f.view;
        let n = f.srcs.len().min(MAX_SRC);
        let mut su = [0f32; 4 * MAX_SRC];
        let mut fu = [0f32; 4 * MAX_SRC];
        let mut spec = [0f32; 4 * MAX_SRC];
        let mut cinfo = [0f32; 4 * MAX_SRC];
        let mut tex = [0u8; 2 * BANDS * MAX_SRC];
        const SPLIT: f32 = 0.5663233;
        const TAU: f32 = std::f32::consts::TAU;
        const HI_K: [f32; 12] = [5.0, 7.0, 9.0, 12.0, 15.0, 19.0, 23.0, 27.0, 32.0, 37.0, 42.0, 48.0];
        let use_trace = self.comp_l.u_trace.is_some() && self.trace.is_some();
        let need_bands_tex = self.emit_l.u_bands.is_some() || self.comp_l.u_bands.is_some();
        let scr_px = ((w as f32 / vp.width_px.max(1) as f32).max(h as f32 / vp.height_px.max(1) as f32)).max(0.125);
        // Reusable stack scratch for 1D angular trace precomputation (zero heap allocs per frame)
        let mut low_raw_lut = [0f32; TRACE_N];
        let mut base_shape_lut = [0f32; TRACE_N];
        let mut d_base_lut = [0f32; TRACE_N];
        let mut det_lut = [0f32; TRACE_N];
        let mut d_det_lut = [0f32; TRACE_N];
        let mut tbox = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        let mut comp_n = 0usize;
        for (i, s) in f.srcs.iter().take(n).enumerate() {
            let sz = s.r * k;
            su[4 * i] = (s.x - f.origin.x) * k;
            su[4 * i + 1] = h as f32 - (s.y - f.origin.y) * k;
            su[4 * i + 2] = sz;
            su[4 * i + 3] = s.level;
            let (wx, wy) = (((s.x - ox) / sc) as f64, ((s.y - oy) / sc) as f64);
            fu[4 * i] = ((wx - fd[0]) * dens) as f32;
            fu[4 * i + 1] = ((fd[3] - wy) * dens) as f32;
            fu[4 * i + 2] = (s.r as f64 / sc as f64 * dens) as f32;
            fu[4 * i + 3] = s.level;
            if need_bands_tex {
                for (b, v) in s.bands.iter().enumerate() { tex[2 * (i * BANDS + b)] = (v.clamp(0., 1.) * 255.) as u8 }
                for (b, v) in s.raw.iter().enumerate() { tex[2 * (i * BANDS + b) + 1] = (v.clamp(0., 1.) * 255.) as u8 }
            }

            // Precompute emit.frag per-source spectral constants: (ts, ol, om, oh)
            let bl_r = sample_band(&s.bands, 0.233); let bl_g = sample_band(&s.raw, 0.233);
            let bm_r = sample_band(&s.bands, 0.543); let bm_g = sample_band(&s.raw, 0.543);
            let bh_r = sample_band(&s.bands, 0.813); let bh_g = sample_band(&s.raw, 0.813);
            let mut wl = bl_r.max(0.).powf(p.gamma);
            let mut wm = bm_r.max(0.).powf(p.gamma) * 1.5;
            let mut wh = bh_r.max(0.).powf(p.gamma) * 2.8;
            wl *= wl; wm *= wm; wh *= wh;
            let ts = (0.5 * wm + wh) / (wl + wm + wh + 1e-4);
            spec[4 * i] = ts;
            spec[4 * i + 1] = (bl_g - bl_r - 0.06).max(0.);
            spec[4 * i + 2] = (bm_g - bm_r - 0.06).max(0.);
            spec[4 * i + 3] = (bh_g - bh_r - 0.06).max(0.);

            // Precompute comp.frag per-source constants & 12 high-band amplitudes
            let band_at = |x: f32, tail: f32| sample_band(&s.raw, x).max(sample_band(&s.bands, x) * tail);
            let low_q = |u: f32| band_at(u * (1.0 - 0.14) * SPLIT, 0.85);
            let (q0, q1, q2, q3) = (low_q(0.15), low_q(0.40), low_q(0.65), low_q(0.88));
            let lo_pow = (0.25 * (q0 + q1 + q2 + q3)).max(0.).powf(p.gamma);
            let mut hi_sq = 0f32;
            let mut hi_peak = 0f32;
            let mut hi_amps = [0f32; 12];
            for j in 0..12 {
                let bx = (SPLIT + 0.015) + (0.99 - (SPLIT + 0.015)) * (j as f32 + 0.5) / 12.0;
                let hv = band_at(bx, 0.80);
                if hv <= 0.16 { continue }
                let hg = smoothstep(0.16, 0.30, hv) * hv;
                let a = hg.max(0.).powf(p.gamma * 0.78);
                hi_sq += a * a;
                hi_peak = hi_peak.max(a);
                let fj = j as f32 / 11.0;
                hi_amps[j] = a * 0.20 * (1.0 - 0.52 * fj);
            }
            let hi_rms = (hi_sq / 12.0).sqrt();
            let mut cwl = (0.5 * (q0 + q1)).max(0.).powf(p.gamma);
            let mut cwm = (0.5 * (q2 + q3)).max(0.).powf(p.gamma) * 1.5;
            let mut cwh = (hi_rms * 1.3 + hi_peak * 0.45) * 2.2;
            cwl *= cwl; cwm *= cwm; cwh *= cwh;
            let sp_t = (0.5 * cwm + cwh) / (cwl + cwm + cwh + 1e-4);

            if use_trace {
                if s.level < 0.01 || p.x[6] <= 1e-3 {
                    // Tight empty interval skips this source in comp.frag immediately
                    cinfo[4 * i] = 1.0;
                    cinfo[4 * i + 1] = 0.0;
                    cinfo[4 * i + 2] = sp_t;
                    cinfo[4 * i + 3] = 0.0;
                    continue;
                }
                // 1) lowRaw(u) for 512 cyclic texel centres u = (t + 0.5) / TRACE_N
                const W: f32 = 0.14;
                let inv_n = 1.0 / TRACE_N as f32;
                for t in 0..TRACE_N {
                    let u = (t as f32 + 0.5) * inv_n;
                    let a = band_at(u * (1.0 - W) * SPLIT, 0.85);
                    low_raw_lut[t] = if u < W {
                        let b = band_at((1.0 - W + u) * SPLIT, 0.85);
                        let m = smoothstep(0.0, W, u);
                        b + (a - b) * m
                    } else {
                        a
                    };
                }
                // 2) 5-tap periodic Gaussian baseShape + angular derivative dBase_dth
                let sample_cyc = |arr: &[f32; TRACE_N], pos: f32| -> f32 {
                    let p0 = pos.rem_euclid(TRACE_N as f32);
                    let i0 = p0 as usize & (TRACE_N - 1);
                    let i1 = (i0 + 1) & (TRACE_N - 1);
                    let fr = p0 - (p0 as usize) as f32;
                    arr[i0] + (arr[i1] - arr[i0]) * fr
                };
                const OFF1: f32 = 0.032 * TRACE_N as f32;
                const OFF2: f32 = 0.068 * TRACE_N as f32;
                let gamma_m1 = p.gamma - 1.0;
                let inv_tau = 1.0 / TAU;
                let mut min_base = f32::INFINITY;
                for t in 0..TRACE_N {
                    let tf = t as f32;
                    let l0 = low_raw_lut[t];
                    let lm1 = sample_cyc(&low_raw_lut, tf - OFF1);
                    let lp1 = sample_cyc(&low_raw_lut, tf + OFF1);
                    let lm2 = sample_cyc(&low_raw_lut, tf - OFF2);
                    let lp2 = sample_cyc(&low_raw_lut, tf + OFF2);
                    let base_b = 0.30 * l0 + 0.22 * (lm1 + lp1) + 0.13 * (lm2 + lp2);
                    let d_base_b_du = 4.3 * (lp1 - lm1) + 5.4 * (lp2 - lm2);
                    let base_m = base_b.max(0.0).powf(p.gamma);
                    let d_base_m_dth = (p.gamma * base_b.max(1e-4).powf(gamma_m1) * d_base_b_du) * inv_tau;
                    let bs = 0.80 * base_m + 0.20 * lo_pow;
                    base_shape_lut[t] = bs;
                    d_base_lut[t] = 0.80 * d_base_m_dth;
                    if bs < min_base { min_base = bs; }
                }
                // 3) 12-harmonic high-frequency detail via drift-free f64 rotation recurrence
                if hi_peak > 1e-4 {
                    det_lut.fill(0.0);
                    d_det_lut.fill(0.0);
                    let min_rt_scr = (sz * (1.03 + p.spread * min_base)) / scr_px;
                    let d_theta = std::f64::consts::TAU / TRACE_N as f64;
                    let theta0 = 0.5 * d_theta;
                    for j in 0..12 {
                        let amp_base = hi_amps[j];
                        if amp_base <= 0.0 { continue }
                        let kj = HI_K[j];
                        let dir = if (j & 1) == 0 { 1.0f64 } else { -1.0f64 };
                        let ph = (j as f64) * 2.39996 + (i as f64) * 1.73 + dir * (f.t as f64) * (0.45 + 0.08 * j as f64);
                        let ang0 = (kj as f64) * theta0 + ph;
                        let dang = (kj as f64) * d_theta;
                        let (dc, ds) = (dang.cos(), dang.sin());
                        let (mut ca, mut sa) = (ang0.cos(), ang0.sin());
                        if TAU * min_rt_scr / kj >= 6.0 {
                            let ak = amp_base * kj;
                            for t in 0..TRACE_N {
                                det_lut[t] += amp_base * ca as f32;
                                d_det_lut[t] -= ak * sa as f32;
                                let nca = ca * dc - sa * ds;
                                sa = sa * dc + ca * ds;
                                ca = nca;
                            }
                        } else {
                            let inv_k_scr = TAU / (kj * scr_px);
                            for t in 0..TRACE_N {
                                let nyq = smoothstep(2.5, 6.0, sz * (1.03 + p.spread * base_shape_lut[t]) * inv_k_scr);
                                let amp_j = amp_base * nyq;
                                det_lut[t] += amp_j * ca as f32;
                                d_det_lut[t] -= amp_j * kj * sa as f32;
                                let nca = ca * dc - sa * ds;
                                sa = sa * dc + ca * ds;
                                ca = nca;
                            }
                        }
                    }
                }
                // 4) Pack 512 RGBA16F texels for row i & compute exact tight radial bounds (rMin2, rMax2)
                let row_off = i * TRACE_N * 4;
                let mut min_rn = f32::INFINITY;
                let mut max_rn = f32::NEG_INFINITY;
                let mut max_e = 0f32;
                let hi_e = hi_peak * 0.95;
                let hi_lift = 0.46 * hi_rms;
                for t in 0..TRACE_N {
                    let (det_c, d_det_c) = if hi_peak > 1e-4 {
                        let th_det = (det_lut[t] * (1.0 / 0.52)).tanh();
                        (0.52 * th_det, d_det_lut[t] * (1.0 - th_det * th_det))
                    } else {
                        (0.0, 0.0)
                    };
                    let bs = base_shape_lut[t];
                    let rn = (bs + hi_lift + det_c).max(-0.02);
                    let dr = d_base_lut[t] + d_det_c;
                    let energy = bs.max(hi_e);
                    if rn < min_rn { min_rn = rn; }
                    if rn > max_rn { max_rn = rn; }
                    if energy > max_e { max_e = energy; }
                    let dst = row_off + t * 4;
                    self.trace_buf[dst] = f32_to_f16(rn);
                    self.trace_buf[dst + 1] = f32_to_f16(dr);
                    self.trace_buf[dst + 2] = f32_to_f16(energy);
                    self.trace_buf[dst + 3] = f32_to_f16(det_c.abs());
                }
                if s.level.max(max_e) <= 0.015 {
                    cinfo[4 * i] = 1.0;
                    cinfo[4 * i + 1] = 0.0;
                } else {
                    let lw = (1.4 * scr_px).max(sz * 0.0085);
                    let rt_min = sz * (1.03 + p.spread * min_rn);
                    let rt_max = sz * (1.03 + p.spread * max_rn);
                    let r_min = (rt_min - 12.0 * lw).min(sz * 0.97).max(0.0);
                    let r_max = rt_max + 12.0 * lw + 1.0;
                    cinfo[4 * i] = r_min * r_min;
                    cinfo[4 * i + 1] = r_max * r_max;
                    let (cx, cy) = (su[4 * i], su[4 * i + 1]);
                    tbox[0] = tbox[0].min(cx - r_max);
                    tbox[1] = tbox[1].min(cy - r_max);
                    tbox[2] = tbox[2].max(cx + r_max);
                    tbox[3] = tbox[3].max(cy + r_max);
                    comp_n = i + 1;
                }
                cinfo[4 * i + 2] = sp_t;
                cinfo[4 * i + 3] = 0.0;
            } else {
                cinfo[4 * i] = lo_pow;
                cinfo[4 * i + 1] = hi_rms;
                cinfo[4 * i + 2] = hi_peak;
                cinfo[4 * i + 3] = sp_t;
            }
        }
        if n > 0 && need_bands_tex {
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, self.bands);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, BANDS as i32, n as i32, glow::RG, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&tex[..2 * BANDS * n])));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        }
        if comp_n > 0 && use_trace && p.x[6] > 1e-3 {
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, self.trace);
            let bytes = std::slice::from_raw_parts(self.trace_buf.as_ptr() as *const u8, comp_n * TRACE_N * 4 * 2);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, TRACE_N as i32, comp_n as i32, glow::RGBA, glow::HALF_FLOAT, glow::PixelUnpackData::Slice(Some(bytes)));
        }
        gl.active_texture(glow::TEXTURE0);
        gl.viewport(0, 0, fw, fh);

        let (prev, next) = (self.cur, 1 - self.cur);
        let prev_tex = self.tg[prev].tex;
        let pe = self.emit.unwrap();
        let el = &self.emit_l;
        gl.use_program(Some(pe));
        el.common.set(gl, fw, fh, f.t, dt, dens as f32);
        if el.u_prev.is_some() { gl.uniform_1_i32(el.u_prev.as_ref(), 0); }
        if el.u_bands.is_some() { gl.uniform_1_i32(el.u_bands.as_ref(), 1); }
        if el.u_n.is_some() { gl.uniform_1_i32(el.u_n.as_ref(), n as i32); }
        if el.u_src.is_some() { gl.uniform_4_f32_slice(el.u_src.as_ref(), &fu); }
        if el.u_spec.is_some() { gl.uniform_4_f32_slice(el.u_spec.as_ref(), &spec); }
        if el.u_fade.is_some() { gl.uniform_1_f32(el.u_fade.as_ref(), 0.5f32.powf(dt / p.half_life.max(1e-3))); }
        if el.u_diffuse.is_some() { gl.uniform_1_f32(el.u_diffuse.as_ref(), p.diffuse); }
        if el.u_swirl.is_some() { gl.uniform_1_f32(el.u_swirl.as_ref(), p.swirl); }
        if el.u_swirl_scale.is_some() { gl.uniform_1_f32(el.u_swirl_scale.as_ref(), p.swirl_scale.max(1.)); }
        if el.u_drift.is_some() { gl.uniform_2_f32(el.u_drift.as_ref(), p.drift[0], -p.drift[1]); }
        if el.u_expand.is_some() { gl.uniform_1_f32(el.u_expand.as_ref(), p.expand); }
        if el.u_spread.is_some() { gl.uniform_1_f32(el.u_spread.as_ref(), p.spread); }
        if el.u_gain.is_some() { gl.uniform_1_f32(el.u_gain.as_ref(), p.gain); }
        if el.u_gamma.is_some() { gl.uniform_1_f32(el.u_gamma.as_ref(), p.gamma); }
        if el.u_core.is_some() { gl.uniform_1_f32(el.u_core.as_ref(), p.core); }
        if el.u_low.is_some() { gl.uniform_3_f32_slice(el.u_low.as_ref(), &p.low); }
        if el.u_mid.is_some() { gl.uniform_3_f32_slice(el.u_mid.as_ref(), &p.mid); }
        if el.u_high.is_some() { gl.uniform_3_f32_slice(el.u_high.as_ref(), &p.high); }
        if el.u_x.is_some() { gl.uniform_1_f32_slice(el.u_x.as_ref(), &p.x); }
        gl.bind_texture(glow::TEXTURE_2D, Some(prev_tex));
        self.pass(gl, pe, Some(self.tg[next].fbo));
        self.cur = next;

        let pb = self.blur.unwrap();
        let bl = &self.blur_l;
        gl.use_program(Some(pb));
        if bl.u_src.is_some() { gl.uniform_1_i32(bl.u_src.as_ref(), 0); }
        if bl.u_x.is_some() { gl.uniform_1_f32_slice(bl.u_x.as_ref(), &p.x); }
        bl.common.set(gl, fw, fh, f.t, dt, dens as f32);
        // the trail into 3 (no blur), or blurred through 2 and 3, each pass twice as wide as the one before
        let mut src = self.tg[next].tex;
        if p.blur_passes == 0 {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.tg[next].fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.tg[3].fbo));
            gl.blit_framebuffer(0, 0, fw, fh, 0, 0, fw, fh, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        }
        for i in 0..p.blur_passes {
            let r = p.blur * (1u32 << i) as f32 / 3.23;
            if bl.u_pass.is_some() { gl.uniform_1_i32(bl.u_pass.as_ref(), i as i32); }
            gl.bind_texture(glow::TEXTURE_2D, Some(src));
            if bl.u_step.is_some() { gl.uniform_2_f32(bl.u_step.as_ref(), r / fw as f32, 0.); }
            self.pass(gl, pb, Some(self.tg[2].fbo));
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tg[2].tex));
            if bl.u_step.is_some() { gl.uniform_2_f32(bl.u_step.as_ref(), 0., r / fh as f32); }
            self.pass(gl, pb, Some(self.tg[3].fbo));
            src = self.tg[3].tex;
        }

        // the field through the camera, onto the screen's buffer: a screen buffer pixel's uv × a + b is the field's
        // uv there (the screen buffer's w × h pixels are w / k × h / k points from the stage's corner, y up)
        let (sx, sy) = (sc as f64, dens);
        let a = [((w as f64 / k as f64) / sx * sy / fw as f64) as f32, ((h as f64 / k as f64) / sx * sy / fh as f64) as f32];
        let b = [(((f.origin.x - ox) as f64 / sx - fd[0]) * sy / fw as f64) as f32,
            ((fd[3] - ((f.origin.y as f64 + h as f64 / k as f64) - oy as f64) / sx) * sy / fh as f64) as f32];
        let precomp_wave = self.comp_l.u_tbox.is_some();
        let wave_step = if precomp_wave { [a[0] / w.max(1) as f32, a[1] / h.max(1) as f32] } else { [0.0, 0.0] };
        self.map_into(gl, self.tg[3].tex, self.sc[0].fbo, w, h, a, b, wave_step, true, 24.);
        if need_trail && self.sc.len() > 1 {
            self.map_into(gl, self.tg[self.cur].tex, self.sc[1].fbo, w, h, a, b, [0.0, 0.0], true, 24.);
        }

        // onto the stage, added to its ground
        let clip = info.clip_rect_in_pixels();
        // Tight scissor rect covering the union of the active world field and active traces: skips empty background px.
        let (sc_x0, sc_y0, sc_w, sc_h) = if precomp_wave && a[0] > 1e-6 && a[1] > 1e-6 {
            let mut u0 = (-b[0] / a[0]) - 2.0 / w.max(1) as f32;
            let mut u1 = ((1.0 - b[0]) / a[0]) + 2.0 / w.max(1) as f32;
            let mut v0 = (-b[1] / a[1]) - 2.0 / h.max(1) as f32;
            let mut v1 = ((1.0 - b[1]) / a[1]) + 2.0 / h.max(1) as f32;
            if comp_n > 0 {
                let (iw, ih) = (1.0 / w.max(1) as f32, 1.0 / h.max(1) as f32);
                u0 = u0.min(tbox[0] * iw);
                v0 = v0.min(tbox[1] * ih);
                u1 = u1.max(tbox[2] * iw);
                v1 = v1.max(tbox[3] * ih);
            }
            let x0 = (vp.left_px + (u0 * vp.width_px as f32).floor() as i32 - 2).max(clip.left_px);
            let y0 = (vp.from_bottom_px + (v0 * vp.height_px as f32).floor() as i32 - 2).max(clip.from_bottom_px);
            let x1 = (vp.left_px + (u1 * vp.width_px as f32).ceil() as i32 + 2).min(clip.left_px + clip.width_px);
            let y1 = (vp.from_bottom_px + (v1 * vp.height_px as f32).ceil() as i32 + 2).min(clip.from_bottom_px + clip.height_px);
            (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
        } else {
            (clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px)
        };
        if sc_w == 0 || sc_h == 0 {
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen_fbo);
            gl.bind_vertex_array(None);
            return;
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, screen_fbo);
        gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(sc_x0, sc_y0, sc_w, sc_h);
        gl.enable(glow::BLEND);
        gl.blend_equation(glow::FUNC_ADD);
        gl.blend_func_separate(glow::ONE, glow::ONE, glow::ZERO, glow::ONE);
        let pc = self.comp.unwrap();
        let cl = &self.comp_l;
        gl.use_program(Some(pc));
        // the blurred light is on unit 0, where an unset sampler reads (older looks name it u_src, which the
        // sources array now is)
        if cl.u_light.is_some() { gl.uniform_1_i32(cl.u_light.as_ref(), 0); }
        if cl.u_trail.is_some() { gl.uniform_1_i32(cl.u_trail.as_ref(), 1); }
        if cl.u_exposure.is_some() { gl.uniform_1_f32(cl.u_exposure.as_ref(), p.exposure); }
        if cl.u_x.is_some() { gl.uniform_1_f32_slice(cl.u_x.as_ref(), &p.x); }
        cl.common.set(gl, w, h, f.t, dt, f.view.0 * k);
        // the sources, their bands/trace LUT and the palette too, so comp can draw sharp things fresh at full resolution
        if cl.u_bands.is_some() { gl.uniform_1_i32(cl.u_bands.as_ref(), 2); }
        if cl.u_trace.is_some() { gl.uniform_1_i32(cl.u_trace.as_ref(), 3); }
        if cl.u_tbox.is_some() {
            let tb = if comp_n > 0 { tbox } else { [1.0, 1.0, 0.0, 0.0] };
            gl.uniform_4_f32(cl.u_tbox.as_ref(), tb[0], tb[1], tb[2], tb[3]);
        }
        if cl.u_n.is_some() { gl.uniform_1_i32(cl.u_n.as_ref(), if use_trace { comp_n } else { n } as i32); }
        if cl.u_src.is_some() { gl.uniform_4_f32_slice(cl.u_src.as_ref(), &su); }
        if cl.u_cinfo.is_some() { gl.uniform_4_f32_slice(cl.u_cinfo.as_ref(), &cinfo); }
        if cl.u_low.is_some() { gl.uniform_3_f32_slice(cl.u_low.as_ref(), &p.low); }
        if cl.u_mid.is_some() { gl.uniform_3_f32_slice(cl.u_mid.as_ref(), &p.mid); }
        if cl.u_high.is_some() { gl.uniform_3_f32_slice(cl.u_high.as_ref(), &p.high); }
        if cl.u_gain.is_some() { gl.uniform_1_f32(cl.u_gain.as_ref(), p.gain); }
        if cl.u_gamma.is_some() { gl.uniform_1_f32(cl.u_gamma.as_ref(), p.gamma); }
        if cl.u_spread.is_some() { gl.uniform_1_f32(cl.u_spread.as_ref(), p.spread); }
        if cl.u_core.is_some() { gl.uniform_1_f32(cl.u_core.as_ref(), p.core); }
        if use_trace {
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, self.trace);
        }
        if cl.u_bands.is_some() {
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, self.bands);
        }
        if need_trail && self.sc.len() > 1 {
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.sc[1].tex));
        }
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(self.sc[0].tex));
        self.pass(gl, pc, screen_fbo);
        gl.bind_vertex_array(None);
    }
}

#[cfg(test)]
mod tests {
    use super::f32_to_f16;

    fn f16_to_f32(h: u16) -> f32 {
        let sign = ((h & 0x8000) as u32) << 16;
        let exp = ((h >> 10) & 0x1f) as i32;
        let mant = (h & 0x03ff) as u32;
        if exp == 0 {
            if mant == 0 { return f32::from_bits(sign); }
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 { m <<= 1; e -= 1; }
            return f32::from_bits(sign | (((e + 127) as u32) << 23) | ((m & 0x03ff) << 13));
        }
        if exp == 31 { return f32::from_bits(sign | 0x7f80_0000 | (mant << 13)); }
        f32::from_bits(sign | (((exp - 15 + 127) as u32) << 23) | (mant << 13))
    }

    #[test]
    fn f32_to_f16_roundtrip_and_bounds() {
        for &v in &[0.0f32, -0.0, 1.0, -0.02, 0.5, 0.52, 1.75, -12.34, 30.5, 1e-4, 65504.0] {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!(back.is_finite(), "non-finite for {v}");
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-4, "{v} -> {back}");
        }
        assert!(f16_to_f32(f32_to_f16(1e9)).is_finite());
        assert!(f16_to_f32(f32_to_f16(-1e9)).is_finite());
        assert_eq!(f32_to_f16(f32::NAN), 0);
    }
}
