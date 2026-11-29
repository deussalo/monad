//! Every part's picture, from stage.js draw*(), motion.js drawCam, pit.js drawPit/drawBall, probe.js drawProbe and
//! field.js drawField. Lengths are world units; widths are screen px, as the canvas's PX.

use super::pen::*;
use cogs_sim::{pit::ball_r, Cog, Field, Host, Part, Str, Track, VoiceKind, World, SCALES, TAU};
use egui::{epaint::Mesh, pos2, vec2, Align2, Color32, Rect, Shape};
use std::collections::HashMap;
use std::f64::consts::PI;

#[derive(PartialEq, Eq, Clone, Copy)]
struct CogKey {
    n: u64,
    tooth: u64,
    layer_nonzero: bool,
    jam: bool,
    is_deck: bool,
    rings: usize,
    div: u64,
    note: bool,
    root_mask: u64,
    roll_neg: bool,
    dots_hash: u64,
    s: u64,
    ppp: u32,
    theme: usize,
}

struct CachedCog {
    key: CogKey,
    static_mesh: Mesh,
    rot_mesh: Mesh,
    /// Per-dot index range `(start, end)` inside `rot_mesh.indices` so flashing dots can be skipped cleanly with zero double-blend.
    dot_ranges: Vec<(u32, u32)>,
}

#[inline]
fn hash_dots(dots: &[cogs_sim::Dot]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (dots.len() as u64);
    for d in dots {
        for v in [d.ring, d.a, d.p, d.v, d.len] {
            h ^= v.to_bits();
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct FieldKey {
    r: u64,
    diffuse: u64,
    mode: u8,
    silent: bool,
    s: u64,
    theme: usize,
}

struct CachedField {
    key: FieldKey,
    mesh: Mesh,
}

/// Pre-tessellated stage geometry cache for cogs (rim, teeth, concentric rings, radial dividers) and FX field radials.
/// Eliminates ~550+ shape tessellations and radial mesh rebuilds every frame while staying 100% pixel-identical.
#[derive(Default)]
pub struct WorldMeshCache {
    scratch: egui::Context,
    cogs: HashMap<u32, CachedCog>,
    fields: HashMap<u32, CachedField>,
}

impl WorldMeshCache {
    fn tess_centered(&self, live_ctx: &egui::Context, s: f64, ppp: f32, draw_fn: impl Fn(&Pen)) -> Mesh {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_center_size(pos2(0.0, 0.0), vec2(16384.0, 16384.0))),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let full = self.scratch.run_ui(raw, |ui| {
            let pen = Pen::new(ui.painter(), s, 0.0, 0.0, f64::NEG_INFINITY);
            draw_fn(&pen);
        });
        let prims = live_ctx.tessellate(full.shapes, ppp);
        let mut merged = Mesh::default();
        for prim in prims {
            if let egui::epaint::Primitive::Mesh(m) = prim.primitive {
                if m.texture_id == merged.texture_id {
                    merged.append(m);
                }
            }
        }
        merged
    }

    fn cog_entry(&mut self, live_ctx: &egui::Context, c: &Cog, s: f64, ppp: f32, note: bool) -> &CachedCog {
        let rings = if !c.is_deck() { c.track.as_ref().map_or(0, |t| t.rings()) } else { 0 };
        let div = if !c.is_deck() { c.track.as_ref().map_or(0.0, |t| t.div) } else { 0.0 };
        let mut root_mask = 0u64;
        if note {
            if let Some(t) = &c.track {
                let base = (t.base() as i64).rem_euclid(12);
                for i in 0..rings.min(64) {
                    if (t.ring_note(i as i64) as i64).rem_euclid(12) == base {
                        root_mask |= 1u64 << i;
                    }
                }
            }
        }
        let roll_neg = c.w < 0.0;
        let dots_hash = if !c.is_deck() { c.track.as_ref().map_or(0, |t| hash_dots(&t.dots)) } else { 0 };
        let key = CogKey {
            n: c.n.to_bits(),
            tooth: c.tooth.to_bits(),
            layer_nonzero: c.layer != 0.0,
            jam: c.jam,
            is_deck: c.is_deck(),
            rings,
            div: div.to_bits(),
            note,
            root_mask,
            roll_neg,
            dots_hash,
            s: s.to_bits(),
            ppp: ppp.to_bits(),
            theme: super::theme::theme_index(),
        };
        let needs_build = self.cogs.get(&c.id).map_or(true, |e| e.key != key);
        if needs_build {
            let r = c.radius();
            let ink = if c.jam { pal().bad } else { pal().dim };
            let mut static_mesh = if c.layer != 0.0 || (note && root_mask != 0) {
                self.tess_centered(live_ctx, s, ppp, |pen| {
                    if c.layer != 0.0 {
                        pen.dashed_circle(0.0, 0.0, r, 1.0, ink, 4.0, 3.0);
                    }
                    if note && !c.is_deck() {
                        if let Some(t) = &c.track {
                            let gap = ring_gap(c);
                            let base = (t.base() as i64).rem_euclid(12);
                            for i in 0..rings {
                                if (t.ring_note(i as i64) as i64).rem_euclid(12) == base {
                                    let rr = c.ring_r(i as f64);
                                    pen.annulus(0.0, 0.0, rr - gap / 2.0, rr + gap / 2.0, pal().pad);
                                }
                            }
                        }
                    }
                })
            } else {
                Mesh::default()
            };
            if c.layer == 0.0 {
                Pen::append_feathered_circle(&mut static_mesh, (r * s) as f32, 1.0, ppp, ink);
            }
            if !c.is_deck() && rings > 0 {
                let faint = pal().faint;
                for i in 0..rings {
                    Pen::append_feathered_circle(&mut static_mesh, (c.ring_r(i as f64) * s) as f32, 1.0, ppp, faint);
                }
            }

            let mut rot_mesh = Mesh::default();
            let n = c.n.max(0.0) as usize;
            if n > 0 {
                let a0 = c.tooth;
                let da = TAU / c.n;
                let (dc, ds) = (da.cos(), da.sin());
                let (mut ca, mut sa) = (a0.cos(), a0.sin());
                let (r0, r1) = ((r - 3.0) * s, (r + 3.0) * s);
                for _ in 0..n {
                    Pen::append_feathered_seg(
                        &mut rot_mesh,
                        pos2((ca * r0) as f32, (sa * r0) as f32),
                        pos2((ca * r1) as f32, (sa * r1) as f32),
                        1.0, ppp, ink,
                    );
                    let nca = ca * dc - sa * ds;
                    sa = sa * dc + ca * ds;
                    ca = nca;
                }
            }
            let mut dot_ranges = Vec::new();
            if !c.is_deck() {
                if let Some(t) = &c.track {
                    let (r_in, r_out) = (c.ring_r(0.0) * s, c.ring_r((rings - 1) as f64) * s);
                    let d_cnt = t.div.max(1.0) as usize;
                    let da = TAU / t.div;
                    let (dc, ds) = (da.cos(), da.sin());
                    let (mut ca, mut sa) = (1.0f64, 0.0f64);
                    let (dim, faint) = (pal().dim, pal().faint);
                    for k in 0..d_cnt {
                        Pen::append_feathered_seg(
                            &mut rot_mesh,
                            pos2((ca * r_in) as f32, (sa * r_in) as f32),
                            pos2((ca * r_out) as f32, (sa * r_out) as f32),
                            1.0, ppp, if note && k % 4 == 0 { dim } else { faint },
                        );
                        let nca = ca * dc - sa * ds;
                        sa = sa * dc + ca * ds;
                        ca = nca;
                    }
                    // Pre-tessellate all unlit dots & long note-tail arcs at th=0 with per-dot index ranges.
                    dot_ranges.reserve(t.dots.len());
                    let px = 1.0 / s;
                    let gap = ring_gap(c);
                    let base_r = if note { (gap * 0.32).clamp(1.5, 4.5) } else { 1.5 * px };
                    let fg = pal().fg;
                    let rdir = if roll_neg { -1.0 } else { 1.0 };
                    for d in &t.dots {
                        let i_start = rot_mesh.indices.len() as u32;
                        let dm = self.tess_centered(live_ctx, s, ppp, |pen| {
                            let rr = c.ring_r(d.ring);
                            let a = d.a;
                            let (dx, dy) = (a.cos() * rr, a.sin() * rr);
                            let pr = base_r * if note { 0.6 + 0.4 * d.v } else { 1.0 + d.v };
                            let col = alpha(fg, (0.3 + 0.7 * d.p) as f32);
                            pen.fill(dx, dy, pr, col);
                            if d.len > 1.0 {
                                let tail = a - rdir * (d.len - 1.0) * TAU / t.div;
                                pen.arc(0.0, 0.0, rr, a.min(tail), a.max(tail), pen.len(pr), col);
                            }
                        });
                        if !dm.indices.is_empty() {
                            let vbase = rot_mesh.vertices.len() as u32;
                            rot_mesh.vertices.extend_from_slice(&dm.vertices);
                            rot_mesh.indices.extend(dm.indices.iter().map(|&idx| vbase + idx));
                        }
                        let i_end = rot_mesh.indices.len() as u32;
                        dot_ranges.push((i_start, i_end));
                    }
                }
            }
            self.cogs.insert(c.id, CachedCog { key, static_mesh, rot_mesh, dot_ranges });
        }
        self.cogs.get(&c.id).unwrap()
    }

    fn field_entry(&mut self, f: &Field, s: f64) -> &CachedField {
        let mode = match f.mode.as_str() {
            "reverb" => 1,
            "dist" => 2,
            _ => 0,
        };
        let silent = f.slot < 0;
        let key = FieldKey {
            r: f.r.to_bits(),
            diffuse: f.diffuse.to_bits(),
            mode,
            silent,
            s: s.to_bits(),
            theme: super::theme::theme_index(),
        };
        let needs_build = self.fields.get(&f.id).map_or(true, |e| e.key != key);
        if needs_build {
            let col = field_color(&f.mode);
            let core = 1.0 - f.diffuse.clamp(0.0, 1.0);
            let a = if silent { 0.05 } else { 0.16 };
            let mut stops = Vec::with_capacity(7);
            stops.push((0.0, alpha(col, (a * 1.25) as f32)));
            if core > 0.02 {
                stops.push((core * 0.98, alpha(col, a as f32)));
            }
            for i in 1..=4 {
                let u = i as f64 / 5.0;
                let r = core + (1.0 - core) * u;
                stops.push((r.min(0.999), alpha(col, (a * (1.0 - smooth(u))) as f32)));
            }
            stops.push((1.0, alpha(col, 0.0)));
            stops.sort_by(|p, q| p.0.partial_cmp(&q.0).unwrap());
            let mesh = Pen::build_radial_mesh(pos2(0.0, 0.0), (f.r * s) as f32, &stops).unwrap_or_default();
            self.fields.insert(f.id, CachedField { key, mesh });
        }
        self.fields.get(&f.id).unwrap()
    }
}

#[inline]
fn append_translated(dst: &mut Mesh, src: &Mesh, cx: f32, cy: f32) {
    if src.indices.is_empty() { return; }
    let base = dst.vertices.len() as u32;
    dst.vertices.extend(src.vertices.iter().map(|v| {
        let mut out = *v;
        out.pos.x += cx;
        out.pos.y += cy;
        out
    }));
    dst.indices.extend(src.indices.iter().map(|&idx| base + idx));
}

#[inline]
fn push_cog_meshes(p: &egui::Painter, st_mesh: &Mesh, rot_mesh: &Mesh, skip_ranges: &[(u32, u32)], cx: f32, cy: f32, th: f64) {
    let nv = st_mesh.vertices.len() + rot_mesh.vertices.len();
    let ni = st_mesh.indices.len() + rot_mesh.indices.len();
    if ni == 0 { return; }
    let mut m = Mesh::default();
    m.vertices.reserve(nv);
    m.indices.reserve(ni);
    m.vertices.extend(st_mesh.vertices.iter().map(|v| {
        let mut out = *v;
        out.pos.x += cx;
        out.pos.y += cy;
        out
    }));
    m.indices.extend_from_slice(&st_mesh.indices);
    if !rot_mesh.indices.is_empty() {
        let base = m.vertices.len() as u32;
        let (ct, st) = (th.cos() as f32, th.sin() as f32);
        m.vertices.extend(rot_mesh.vertices.iter().map(|v| {
            let mut out = *v;
            let (x, y) = (v.pos.x, v.pos.y);
            out.pos.x = x * ct - y * st + cx;
            out.pos.y = x * st + y * ct + cy;
            out
        }));
        if skip_ranges.is_empty() {
            m.indices.extend(rot_mesh.indices.iter().map(|&idx| base + idx));
        } else {
            let mut cursor = 0usize;
            for &(s0, s1) in skip_ranges {
                let (s0, s1) = (s0 as usize, s1 as usize);
                if s0 > cursor {
                    m.indices.extend(rot_mesh.indices[cursor..s0].iter().map(|&idx| base + idx));
                }
                cursor = cursor.max(s1);
            }
            if cursor < rot_mesh.indices.len() {
                m.indices.extend(rot_mesh.indices[cursor..].iter().map(|&idx| base + idx));
            }
        }
    }
    p.add(Shape::mesh(m));
}

pub const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
pub fn note_name(m: i64) -> String {
    format!("{}{}", NOTE_NAMES[m.rem_euclid(12) as usize], m.div_euclid(12) - 1)
}
pub fn wrap_pi(a: f64) -> f64 {
    cogs_sim::wrap(a + PI) - PI
}
/// The gap between a disc's rings, in world units.
pub fn ring_gap(c: &Cog) -> f64 {
    let n = c.track.as_ref().map(|t| t.rings()).unwrap_or(1);
    if n > 1 { c.radius() * 0.65 / (n - 1) as f64 } else { c.radius() * 0.3 }
}
/// A disc is a score once its rings are 12 px apart on screen.
pub fn note_mode(c: &Cog, zoom: f64) -> bool {
    c.track.is_some() && ring_gap(c) * zoom >= 12.0
}
pub fn roll_dir(c: &Cog) -> f64 {
    if c.w < 0.0 { -1.0 } else { 1.0 }
}

/// What the drawing needs to know of the selection.
#[derive(Default, Clone)]
pub struct Marks {
    /// A selected pin: (cog id, ring, angle).
    pub dot: Option<(u32, f64, f64)>,
    /// The zoom from which a disc face is a score to edit, and drawn as one (0: by ring spacing alone).
    pub score_zoom: f64,
    /// The samples, for a deck disc's waveform (none: a picture, as on the shelf).
    pub lib: Option<std::sync::Arc<super::deck::SampleLib>>,
    /// The tooth grid's lock is on: a cog free of it wears a dashed ring outside its teeth.
    pub grid: bool,
    /// Cogs held to the grid but off it (no size fitted): a dashed ring in the danger colour.
    pub off_grid: Vec<u32>,
}

fn draw_cog_cached(pen: &Pen, c: &Cog, th: f64, marks: &Marks, cache: &mut WorldMeshCache) {
    let px = pen.px();
    let r = c.radius();
    let (mut x, mut y) = (c.x, c.y);
    if c.jam {
        let k = pen.now;
        x += (k * 71.0).sin() * 1.3 * px;
        y += (k * 53.0).cos() * 1.3 * px;
    }
    let note = !c.is_deck() && note_mode(c, pen.s) && pen.s >= marks.score_zoom;
    let ppp = pen.p.ctx().pixels_per_point();
    let center = pen.at(x, y);
    // Identify the 0-3 currently flashing dots on this cog so we skip their cached unlit triangles (zero double-blend)
    // and draw only flashing dots (plus any selected-dot halo) live.
    let mut flashing: Vec<usize> = Vec::new();
    if !c.is_deck() {
        if let Some(t) = &c.track {
            for (di, d) in t.dots.iter().enumerate() {
                if pen.glow(d.flash) > 0.03 {
                    flashing.push(di);
                }
            }
        }
    }
    {
        let entry = cache.cog_entry(pen.p.ctx(), c, pen.s, ppp, note);
        let mut skip_ranges: Vec<(u32, u32)> = Vec::with_capacity(flashing.len());
        for &di in &flashing {
            if let Some(&rng) = entry.dot_ranges.get(di) {
                if rng.1 > rng.0 { skip_ranges.push(rng); }
            }
        }
        push_cog_meshes(pen.p, &entry.static_mesh, &entry.rot_mesh, &skip_ranges, center.x, center.y, th);
    }
    if c.is_deck() {
        super::deck::draw_deck_face(pen, c, th, x, y, marks.lib.as_deref());
    } else if let Some(t) = &c.track {
        let gap = ring_gap(c);
        let base = if note { (gap * 0.32).clamp(1.5, 4.5) } else { 1.5 * px };
        for &di in &flashing {
            let d = &t.dots[di];
            let rr = c.ring_r(d.ring);
            let a = th + d.a;
            let (dx, dy) = (x + a.cos() * rr, y + a.sin() * rr);
            let pr = base * if note { 0.6 + 0.4 * d.v } else { 1.0 + d.v } + 2.0 * pen.glow(d.flash) * px;
            let col = alpha(pen.hot(d.flash, pal().fg), (0.3 + 0.7 * d.p) as f32);
            pen.fill(dx, dy, pr, col);
            if d.len > 1.0 {
                let tail = a - roll_dir(c) * (d.len - 1.0) * TAU / t.div;
                pen.arc(x, y, rr, a.min(tail), a.max(tail), pen.len(pr), col);
            }
        }
        if let Some((mid, mring, ma)) = marks.dot {
            if mid == c.id {
                for d in &t.dots {
                    if mring == d.ring && (wrap_pi(ma - d.a)).abs() < 1e-6 {
                        let rr = c.ring_r(d.ring);
                        let a = th + d.a;
                        let (dx, dy) = (x + a.cos() * rr, y + a.sin() * rr);
                        let pr = base * if note { 0.6 + 0.4 * d.v } else { 1.0 + d.v } + 2.0 * pen.glow(d.flash) * px;
                        pen.circle(dx, dy, pr + 3.0 * px, 1.0, pal().sel);
                    }
                }
            }
        }
    }
    pen.line(x, y, x + th.cos() * (r - 5.0), y + th.sin() * (r - 5.0), 1.0, pal().fg);
    if marks.grid && c.free {
        pen.dashed_circle(x, y, r + 6.0 * px, 1.5, pal().orange, 3.0, 3.0);
    } else if marks.grid && marks.off_grid.contains(&c.id) {
        pen.dashed_circle(x, y, r + 6.0 * px, 1.5, pal().bad, 3.0, 3.0);
    }
    if c.motor.is_some() {
        pen.circle(x, y, (5.0 * px).max(r * 0.3), 2.0, if c.jam { pal().bad } else if c.w != 0.0 { pal().hot } else { pal().dim });
    }
    let hub = if c.jam { pal().bad } else { pal().fg };
    if c.motor.is_some() { pen.fill(x, y, 3.0 * px, hub) } else { pen.circle(x, y, 3.0 * px, 1.0, hub) }
    if c.is_deck() {
        super::deck::draw_styluses(pen, c, x, y);
    }
}

pub fn draw_cog(pen: &Pen, c: &Cog, th: f64, marks: &Marks) {
    let px = pen.px();
    let r = c.radius();
    let (mut x, mut y) = (c.x, c.y);
    if c.jam {
        let k = pen.now;
        x += (k * 71.0).sin() * 1.3 * px;
        y += (k * 53.0).cos() * 1.3 * px;
    }
    let ink = if c.jam { pal().bad } else { pal().dim };
    if c.layer != 0.0 { pen.dashed_circle(x, y, r, 1.0, ink, 4.0, 3.0) } else { pen.circle(x, y, r, 1.0, ink) }
    let n = c.n.max(0.0) as usize;
    if n > 0 {
        let a0 = th + c.tooth;
        let da = TAU / c.n;
        let (dc, ds) = (da.cos(), da.sin());
        let (mut ca, mut sa) = (a0.cos(), a0.sin());
        let (r0, r1) = (r - 3.0, r + 3.0);
        for _ in 0..n {
            pen.line(x + ca * r0, y + sa * r0, x + ca * r1, y + sa * r1, 1.0, ink);
            let nca = ca * dc - sa * ds;
            sa = sa * dc + ca * ds;
            ca = nca;
        }
    }
    if c.is_deck() {
        super::deck::draw_deck_face(pen, c, th, x, y, marks.lib.as_deref());
    } else if let Some(t) = &c.track {
        draw_disc_face(pen, c, t, th, x, y, marks);
    }
    pen.line(x, y, x + th.cos() * (r - 5.0), y + th.sin() * (r - 5.0), 1.0, pal().fg);
    // free of the tooth grid while it is on: off the grid, and seen to be
    if marks.grid && c.free {
        pen.dashed_circle(x, y, r + 6.0 * px, 1.5, pal().orange, 3.0, 3.0);
    } else if marks.grid && marks.off_grid.contains(&c.id) {
        pen.dashed_circle(x, y, r + 6.0 * px, 1.5, pal().bad, 3.0, 3.0);
    }
    if c.motor.is_some() {
        pen.circle(x, y, (5.0 * px).max(r * 0.3), 2.0, if c.jam { pal().bad } else if c.w != 0.0 { pal().hot } else { pal().dim });
    }
    let hub = if c.jam { pal().bad } else { pal().fg };
    if c.motor.is_some() { pen.fill(x, y, 3.0 * px, hub) } else { pen.circle(x, y, 3.0 * px, 1.0, hub) }
    if c.is_deck() {
        super::deck::draw_styluses(pen, c, x, y);
    }
}

fn draw_disc_face(pen: &Pen, c: &Cog, t: &Track, th: f64, x: f64, y: f64, marks: &Marks) {
    let note = note_mode(c, pen.s) && pen.s >= marks.score_zoom;
    let gap = ring_gap(c);
    let rings = t.rings();
    let (r_in, r_out) = (c.ring_r(0.0), c.ring_r((rings - 1) as f64));
    if note {
        for i in 0..rings {
            if (t.ring_note(i as i64) as i64).rem_euclid(12) == (t.base() as i64).rem_euclid(12) {
                let rr = c.ring_r(i as f64);
                pen.annulus(x, y, rr - gap / 2.0, rr + gap / 2.0, pal().pad);
            }
        }
    }
    for i in 0..rings {
        pen.circle(x, y, c.ring_r(i as f64), 1.0, pal().faint);
    }
    let div = t.div.max(1.0) as usize;
    let da = TAU / t.div;
    let (dc, ds) = (da.cos(), da.sin());
    let (mut ca, mut sa) = (th.cos(), th.sin());
    let (dim, faint) = (pal().dim, pal().faint);
    for k in 0..div {
        pen.line(x + ca * r_in, y + sa * r_in, x + ca * r_out, y + sa * r_out, 1.0, if note && k % 4 == 0 { dim } else { faint });
        let nca = ca * dc - sa * ds;
        sa = sa * dc + ca * ds;
        ca = nca;
    }
    draw_disc_dots(pen, c, t, th, x, y, note, marks);
}

fn draw_disc_dots(pen: &Pen, c: &Cog, t: &Track, th: f64, x: f64, y: f64, note: bool, marks: &Marks) {
    let px = pen.px();
    let gap = ring_gap(c);
    let base = if note { (gap * 0.32).clamp(1.5, 4.5) } else { 1.5 * px };
    for d in &t.dots {
        let rr = c.ring_r(d.ring);
        let a = th + d.a;
        let (dx, dy) = (x + a.cos() * rr, y + a.sin() * rr);
        let pr = base * if note { 0.6 + 0.4 * d.v } else { 1.0 + d.v } + 2.0 * pen.glow(d.flash) * px;
        let col = alpha(pen.hot(d.flash, pal().fg), (0.3 + 0.7 * d.p) as f32);
        pen.fill(dx, dy, pr, col);
        if d.len > 1.0 {
            let tail = a - roll_dir(c) * (d.len - 1.0) * TAU / t.div;
            pen.arc(x, y, rr, a.min(tail), a.max(tail), pen.len(pr), col);
        }
        if marks.dot.map_or(false, |(id, ring, da)| id == c.id && ring == d.ring && (wrap_pi(da - d.a)).abs() < 1e-6) {
            pen.circle(dx, dy, pr + 3.0 * px, 1.0, pal().sel);
        }
    }
}

/// An arm's flex after a strike: a damped wobble.
pub fn arm_bend(bend_t: f64, bend_a: f64, now: f64) -> f64 {
    let age = now - bend_t;
    if age >= 0.0 && age < 2.0 { bend_a * (-age / 0.25).exp() * (age * TAU * 9.0).cos() } else { 0.0 }
}
pub fn draw_arm(pen: &Pen, cx: f64, cy: f64, ang: f64, r0: f64, len: f64, bend: f64, flash: f64) {
    let (bx, by) = (cx + ang.cos() * r0, cy + ang.sin() * r0);
    let (mx, my) = (bx + ang.cos() * len / 2.0, by + ang.sin() * len / 2.0);
    let (tx, ty) = (bx + (ang + bend).cos() * len, by + (ang + bend).sin() * len);
    pen.quad((bx, by), (mx, my), (tx, ty), 3.0, pen.hot(flash, pal().fg));
}

pub fn emblem(pen: &Pen, kind: VoiceKind, x: f64, y: f64, r: f64, col: Color32, w: f32) {
    match kind {
        VoiceKind::Kick => pen.circle(x, y, r * 0.45, w, col),
        VoiceKind::Snare => {
            pen.line(x - r * 0.5, y - r * 0.15, x + r * 0.5, y - r * 0.15, w, col);
            pen.line(x - r * 0.5, y + r * 0.15, x + r * 0.5, y + r * 0.15, w, col);
        }
        VoiceKind::Hat => {
            pen.line(x - r * 0.55, y, x + r * 0.55, y, w, col);
            pen.circle(x, y, r * 0.12, w, col);
        }
        VoiceKind::Synth => {
            let a = (x - r * 0.35, y + r * 0.3);
            pen.quad(a, (x - r * 0.35, y - r * 0.5), (x, y - r * 0.5), w, col);
            pen.quad((x, y - r * 0.5), (x + r * 0.35, y - r * 0.5), (x + r * 0.35, y + r * 0.3), w, col);
            pen.line(x + r * 0.35, y + r * 0.3, a.0, a.1, w, col);
        }
        k => {
            let ch = &k.name()[..1];
            pen.text(x, y + r * 0.05, ch, pen.len(r), col, Align2::CENTER_CENTER);
        }
    }
}

pub fn draw_pad(pen: &Pen, x: f64, y: f64, r: f64, kind: VoiceKind, flash: f64, last_v: f64, v_ref: f64) {
    let px = pen.px();
    if flash.is_finite() && pen.now >= flash {
        let dt = pen.now - flash;
        if dt < 0.6 {
            let k = dt / 0.6;
            let amp = (last_v / v_ref).clamp(0.25, 1.0);
            pen.circle(x, y, r + 3.0 * px + k * (14.0 + 26.0 * amp) * px, 1.0, alpha(pal().hot, ((1.0 - k) * 0.6 * amp) as f32));
        }
    }
    pen.fill(x, y, r, pen.hot(flash, pal().pad));
    pen.circle(x, y, r, 1.0, pal().fg);
    if r / px > 10.0 {
        emblem(pen, kind, x, y, r, pal().dim, 1.0);
    }
}

pub fn draw_reader(pen: &Pen, x1: f64, y1: f64, x2: f64, y2: f64, tines: f64, flash: f64) {
    let px = pen.px();
    let (ex, ey) = (x2 - x1, y2 - y1);
    let l = {
        let l = ex.hypot(ey);
        if l == 0.0 { 1.0 } else { l }
    };
    pen.line(x1, y1, x2, y2, 2.0, pen.hot(flash, pal().read));
    let n = tines.max(0.0) as usize;
    for i in 1..n {
        let u = i as f64 / tines;
        pen.line(x1 + ex * u - ey / l * 4.0 * px, y1 + ey * u + ex / l * 4.0 * px, x1 + ex * u + ey / l * 4.0 * px, y1 + ey * u - ex / l * 4.0 * px, 1.0, pal().read);
    }
    pen.fill(x1, y1, 2.5 * px, pal().read);
    pen.fill(x2, y2, 2.5 * px, pal().read);
}

pub fn draw_string(pen: &Pen, s: &Str) {
    let px = pen.px();
    let (ex, ey) = (s.x2 - s.x1, s.y2 - s.y1);
    let l = {
        let l = ex.hypot(ey);
        if l == 0.0 { 1.0 } else { l }
    };
    let age = pen.now - if s.flash.is_finite() { s.flash } else { -9.0 };
    let amp = if age >= 0.0 && age < 2.0 { (s.last_v / 60.0).min(8.0) * (-age / 0.35).exp() * (age * TAU * 11.0).sin() } else { 0.0 };
    let u = if s.hits > 0 { s.last_u } else { 0.5 };
    let (mx, my) = (s.x1 + ex * u - ey / l * amp, s.y1 + ey * u + ex / l * amp);
    let w = if s.kind == "bar" { 4.0 } else { 1.5 };
    pen.poly(vec![pen.at(s.x1, s.y1), pen.at(mx, my), pen.at(s.x2, s.y2)], w, pen.hot(s.flash, pal().fg));
    pen.fill(s.x1, s.y1, 2.5 * px, pal().dim);
    pen.fill(s.x2, s.y2, 2.5 * px, pal().dim);
}

pub fn draw_belt(pen: &Pen, lines: &[[f64; 4]], offset: f64) {
    // the canvas's lineDashOffset is in world units here; the dash is 6 px on, 5 off
    let period = 11.0f32;
    let off = (-(offset * pen.s) as f32).rem_euclid(period);
    for l in lines {
        pen.dashed(l[0], l[1], l[2], l[3], 2.0, pal().dim, 6.0, 5.0, off);
    }
}

/// Paused, a selected plate shows where its 0 is: a tick outside the rim, lit when the plate stands on it.
pub fn zero_tick(pen: &Pen, c: &Cog, rth: f64) {
    let px = pen.px();
    let r = c.radius();
    let on = wrap_pi(rth).abs() < 1e-3;
    pen.line(c.x + r + 5.0 * px, c.y, c.x + r + 15.0 * px, c.y, if on { 2.0 } else { 1.0 }, if on { pal().hot } else { pal().sel });
}
pub fn halo(pen: &Pen, x: f64, y: f64, r: f64) {
    pen.circle(x, y, r + 3.0 * pen.px(), 1.5, pal().sel);
}

// ---------- the cam ----------
pub fn cam_rb(c: &Cog) -> f64 {
    (c.radius() * 0.78).max(8.0)
}
pub fn draw_cam(pen: &Pen, m: &cogs_sim::Cam, c: &Cog, th: f64) {
    let px = pen.px();
    let rb = cam_rb(c);
    let roll = |y: f64| rb * (0.45 + 0.55 * y);
    let n = cogs_sim::CAM_N;
    let mut pts = Vec::with_capacity(n);
    let w0 = th + TAU * m.phase;
    let dw = TAU / n as f64;
    let (dc, ds) = (dw.cos(), dw.sin());
    let (mut ca, mut sa) = (w0.cos(), w0.sin());
    for i in 0..n {
        let r = roll(m.prof[i]);
        pts.push(pen.at(c.x + ca * r, c.y + sa * r));
        let nca = ca * dc - sa * ds;
        sa = sa * dc + ca * ds;
        ca = nca;
    }
    pen.closed(pts, 1.5, alpha(pal().hot, 0.85));
    let mut lo = 0;
    for i in 1..n {
        if m.prof[i] < m.prof[lo] {
            lo = i;
        }
    }
    let w = th + TAU * (lo as f64 / n as f64 + m.phase);
    let r = roll(m.prof[lo]);
    pen.fill(c.x + w.cos() * r, c.y + w.sin() * r, 1.8 * px, pal().hot);
    let y = m.at(m.u(th));
    let r = roll(y);
    let (ca, sa) = (m.ang.cos(), m.ang.sin());
    pen.line(c.x + ca * r, c.y + sa * r, c.x + ca * (r + 14.0), c.y + sa * (r + 14.0), 2.0, pal().fg);
    pen.circle(c.x + ca * r, c.y + sa * r, 2.2 * px, 1.0, pal().fg);
    pen.fill(c.x + ca * (r + 14.0), c.y + sa * (r + 14.0), 2.6 * px, pal().fg);
    let (g0, g1) = (roll(0.0) + 14.0, roll(1.0) + 14.0);
    for s in [-1.0, 1.0] {
        pen.line(c.x + ca * g0 + s * sa * 4.0 * px, c.y + sa * g0 - s * ca * 4.0 * px, c.x + ca * g1 + s * sa * 4.0 * px, c.y + sa * g1 - s * ca * 4.0 * px, 1.0, pal().dim);
    }
}
pub fn cam_tip(m: &cogs_sim::Cam, c: &Cog, th: f64) -> (f64, f64) {
    let rb = cam_rb(c);
    let r = rb * (0.45 + 0.55 * m.at(m.u(th))) + 14.0;
    (c.x + m.ang.cos() * r, c.y + m.ang.sin() * r)
}

// ---------- the ball pit ----------
pub fn draw_pit(pen: &Pen, x: f64, y: f64, w: f64, flash: f64) {
    let r = w / 2.0;
    pen.fill(x, y, r, alpha(pal().pad, 0.35));
    pen.circle(x, y, r, 2.0, pen.hot(flash, pal().dim));
    pen.arc(x, y, r * 0.86, PI * 1.08, PI * 1.42, 1.5, alpha(pal().fg, 0.18));
    pen.arc(x, y, r * 0.9, PI * 0.1, PI * 0.55, 1.5, alpha(pal().fg, 0.08));
}
pub fn draw_ball(pen: &Pen, x: f64, y: f64, r: f64, note: i32, flash: f64, big: bool) {
    let px = pen.px();
    let g = pen.glow(flash);
    if flash.is_finite() && pen.now >= flash && pen.now - flash < 0.4 {
        let k = (pen.now - flash) / 0.4;
        pen.circle(x, y, r + 2.0 * px + k * 10.0 * px, 1.0, alpha(pal().hot, ((1.0 - k) * 0.5) as f32));
    }
    pen.fill(x, y, r, pal().pad);
    pen.circle(x, y, r, 1.0, if g > 0.03 { pal().hot } else { pal().fg });
    let a = (note.rem_euclid(12)) as f64 / 12.0 * TAU - PI / 2.0;
    let (ca, sa) = (a.cos(), a.sin());
    pen.line(x + ca * r * 0.55, y + sa * r * 0.55, x + ca * r, y + sa * r, 1.5, if g > 0.03 { pal().hot } else { pal().dim });
    if big && r * pen.s >= 14.0 {
        pen.text(x, y, NOTE_NAMES[note.rem_euclid(12) as usize], (11.0f64).min(r * pen.s * 0.5) as f32, pal().dim, Align2::CENTER_CENTER);
    }
}
pub fn draw_pit_sel(pen: &Pen, x: f64, y: f64, w: f64) {
    let px = pen.px();
    let r = w / 2.0;
    pen.circle(x, y, r + 4.0 * px, 1.5, pal().sel);
}

// ---------- the FX field ----------
pub fn field_color(mode: &str) -> Color32 {
    match mode {
        "reverb" => pal().purple,
        "dist" => pal().orange,
        _ => pal().blue,
    }
}
pub fn field_glyph(pen: &Pen, mode: &str, x: f64, y: f64, s: f64, w: f32, col: Color32) {
    match mode {
        "delay" => {
            for i in 0..3 {
                let r = s * (0.35 + i as f64 * 0.35);
                pen.arc(x - s * 0.6, y, r, -0.9, 0.9, w, col);
            }
        }
        "reverb" => {
            pen.circle(x, y, s * 0.3, w, col);
            pen.circle(x, y, s * 0.75, w, col);
        }
        _ => {
            let mut pts = vec![pen.at(x - s, y)];
            for i in 0..4 {
                pts.push(pen.at(x - s + (i as f64 + 0.5) * s / 2.0, y + if i % 2 == 1 { s * 0.7 } else { -s * 0.7 }));
            }
            pts.push(pen.at(x + s, y));
            pen.poly(pts, w, col);
        }
    }
}
fn smooth(u: f64) -> f64 {
    u * u * (3.0 - 2.0 * u)
}
fn draw_field_overlay(pen: &Pen, f: &Field) {
    let px = pen.px();
    let col = field_color(&f.mode);
    let silent = f.slot < 0;
    for h in &f.flashes {
        if pen.now < h.t {
            continue;
        }
        let k = (pen.now - h.t) / 0.5;
        if k > 1.0 {
            continue;
        }
        pen.circle(h.x, h.y, (4.0 + k * 26.0) * px, 1.5, alpha(col, ((1.0 - k) * 0.6 * (h.a * 1.5).min(1.0)) as f32));
    }
    let ink = alpha(col, if silent { 0.4 } else { 0.9 });
    pen.circle(f.x, f.y, 9.0 * px, 1.2, ink);
    field_glyph(pen, &f.mode, f.x, f.y, 6.0 * px, 1.2, ink);
}

pub fn draw_field(pen: &Pen, f: &Field) {
    let px = pen.px();
    let col = field_color(&f.mode);
    let core = 1.0 - f.diffuse.clamp(0.0, 1.0);
    let silent = f.slot < 0;
    let a = if silent { 0.05 } else { 0.16 };
    let mut stops = vec![(0.0, alpha(col, (a * 1.25) as f32))];
    if core > 0.02 {
        stops.push((core * 0.98, alpha(col, a as f32)));
    }
    for i in 1..=4 {
        let u = i as f64 / 5.0;
        let r = core + (1.0 - core) * u;
        stops.push((r.min(0.999), alpha(col, (a * (1.0 - smooth(u))) as f32)));
    }
    stops.push((1.0, alpha(col, 0.0)));
    stops.sort_by(|p, q| p.0.partial_cmp(&q.0).unwrap());
    pen.radial(f.x, f.y, f.r, &stops);
    for h in &f.flashes {
        if pen.now < h.t {
            continue;
        }
        let k = (pen.now - h.t) / 0.5;
        if k > 1.0 {
            continue;
        }
        pen.circle(h.x, h.y, (4.0 + k * 26.0) * px, 1.5, alpha(col, ((1.0 - k) * 0.6 * (h.a * 1.5).min(1.0)) as f32));
    }
    let ink = alpha(col, if silent { 0.4 } else { 0.9 });
    pen.circle(f.x, f.y, 9.0 * px, 1.2, ink);
    field_glyph(pen, &f.mode, f.x, f.y, 6.0 * px, 1.2, ink);
}
pub fn draw_field_sel(pen: &Pen, f: &Field) {
    let px = pen.px();
    let col = field_color(&f.mode);
    pen.dashed_circle(f.x, f.y, f.r, 1.0, alpha(col, 0.6), 4.0, 5.0);
    let core = 1.0 - f.diffuse.clamp(0.0, 1.0);
    if core > 0.02 && core < 0.98 {
        pen.dashed_circle(f.x, f.y, f.r * core, 1.0, alpha(col, 0.3), 4.0, 5.0);
    }
    halo(pen, f.x, f.y, 9.0 * px);
    let (hx, hy) = field_handle(f);
    pen.fill(hx, hy, 4.0 * px, alpha(col, 1.0));
    pen.circle(hx, hy, 4.0 * px, 1.0, pal().fg);
}
pub fn field_handle(f: &Field) -> (f64, f64) {
    (f.x + f.r * std::f64::consts::FRAC_1_SQRT_2, f.y + f.r * std::f64::consts::FRAC_1_SQRT_2)
}

// ---------- the probe ----------
pub fn draw_probe(pen: &Pen, w: &World, pr: &cogs_sim::Probe) {
    if !w.probe_alive(pr) {
        return;
    }
    let px = pen.px();
    let q = w.probe_point(pr);
    let y = w.probe_now(pr);
    let g = 8.0 * px;
    if pr.axis == cogs_sim::Axis::Reach {
        let c = if pr.host == Some(Host::Ball) {
            let p = &w.pits[pr.on_ix.unwrap()];
            (p.x, p.y)
        } else {
            let c = &w.cogs[w.probe_cog(pr).unwrap()];
            (c.x, c.y)
        };
        pen.dashed(c.0, c.1, q.0, q.1, 1.0, alpha(pal().sel, 0.5), 2.0, 3.0, 0.0);
    } else {
        let (x0, x1, y0, y1) = if pr.host == Some(Host::Ball) {
            let p = &w.pits[pr.on_ix.unwrap()];
            (p.x - p.w / 2.0, p.x + p.w / 2.0, p.y - p.h / 2.0, p.y + p.h / 2.0)
        } else {
            let c = &w.cogs[w.probe_cog(pr).unwrap()];
            let b = pr.tbox;
            (c.x + b[0], c.x + b[1], c.y + b[2], c.y + b[3])
        };
        let ink = alpha(pal().sel, 0.55);
        if pr.axis == cogs_sim::Axis::Y {
            let (rx, ty) = (x1 + g, y1 + (y0 - y1) * y);
            pen.line(rx, y0, rx, y1, 1.0, ink);
            pen.line(rx - 3.0 * px, ty, rx + 3.0 * px, ty, 1.0, ink);
            pen.dashed(q.0, q.1, rx, ty, 1.0, ink, 2.0, 3.0, 0.0);
        } else {
            let (ry, tx) = (y1 + g, x0 + (x1 - x0) * y);
            pen.line(x0, ry, x1, ry, 1.0, ink);
            pen.line(tx, ry - 3.0 * px, tx, ry + 3.0 * px, 1.0, ink);
            pen.dashed(q.0, q.1, tx, ry, 1.0, ink, 2.0, 3.0, 0.0);
        }
    }
    pen.circle(q.0, q.1, 3.2 * px, 1.0, pal().sel);
    pen.line(q.0 - 5.0 * px, q.1, q.0 + 5.0 * px, q.1, 1.0, pal().sel);
    pen.line(q.0, q.1 - 5.0 * px, q.0, q.1 + 5.0 * px, 1.0, pal().sel);
    let mut drawn: Vec<Part> = Vec::new();
    for t in pr.to.into_iter().chain(pr.more.iter().map(|l| l.to)) {
        if drawn.contains(&t) { continue }
        drawn.push(t);
        if let Some(b) = part_point(w, t) {
            pen.dashed(q.0, q.1, b.0, b.1, 1.0, alpha(pal().sel, 0.6), 2.0, 3.0, 0.0);
            pen.fill(b.0, b.1, 2.0 * px, pal().sel);
        }
    }
}
/// A voiced part's place: a reader's middle, a pad's or sphere's centre.
pub fn part_point(w: &World, p: Part) -> Option<(f64, f64)> {
    match p {
        Part::Reader(i) => w.readers.iter().find(|r| r.id == i).map(|r| ((r.x1 + r.x2) / 2.0, (r.y1 + r.y2) / 2.0)),
        Part::Pad(i) => w.pads.iter().find(|r| r.id == i).map(|r| (r.x, r.y)),
        Part::Pit(i) => w.pits.iter().find(|r| r.id == i).map(|r| (r.x, r.y)),
        Part::String(i) => w.strings.iter().find(|r| r.id == i).map(|r| ((r.x1 + r.x2) / 2.0, (r.y1 + r.y2) / 2.0)),
        Part::Deck(i) => w.cog(i).map(|c| (c.x, c.y)),
    }
}

// ---------- the LFO disc ----------
/// Its wave drawn round the disc (one cycle a turn, the radius its value), turning as it runs so the part about to be
/// heard comes round to the reader at 12 o'clock; a dot where the reader is, its rate in the middle.
pub fn lfo_face(pen: &Pen, l: &cogs_sim::lfo::Lfo, u_now: f64, live: bool) {
    let px = pen.px();
    let (x, y, r) = (l.x, l.y, l.r);
    let col = pal().green;
    pen.fill(x, y, r, pal().deep);
    pen.circle(x, y, r, 1.0, alpha(col, 0.8));
    let cyc = l.cycles();
    let rad = |v: f64| r * (0.3 + 0.55 * v);
    let n = 120;
    let mut pts = Vec::with_capacity(n + 1);
    let da = TAU / n as f64;
    let (dc, ds) = (da.cos(), da.sin());
    // clockwise from 12 o'clock (-PI/2 => cos=0, sin=-1)
    let (mut ca, mut sa) = (0.0f64, -1.0f64);
    let inv_n = 1.0 / n as f64;
    let inv_cyc = 1.0 / cyc;
    for i in 0..=n {
        let f = i as f64 * inv_n;
        let rr = rad(l.at(u_now + f * inv_cyc));
        let (cv, sv) = if i == n { (0.0, -1.0) } else { (ca, sa) };
        pts.push(pen.at(x + cv * rr, y + sv * rr));
        let nca = ca * dc - sa * ds;
        sa = sa * dc + ca * ds;
        ca = nca;
    }
    pen.poly(pts, 1.6, if live { col } else { alpha(col, 0.55) });
    pen.circle(x, y, rad(0.0), 1.0, alpha(col, 0.18));
    // the reader: a tick over the rim, and the value it reads
    let v = l.at(u_now);
    pen.line(x, y - r - 2.0 * px, x, y - r + 6.0 * px, 2.0, pal().fg);
    pen.fill(x, y - rad(v), 3.0 * px, pal().hot);
}
pub fn fmt_rate(hz: f64) -> String {
    if hz >= 10.0 { format!("{hz:.1}") } else if hz >= 1.0 { format!("{hz:.2}") } else { format!("{hz:.3}") }
}
pub fn draw_lfo(pen: &Pen, w: &World, l: &cogs_sim::lfo::Lfo) {
    if pen.visible_circle(l.x, l.y, l.r, 20.0) {
        lfo_face(pen, l, w.lfo_u_drawn(l), !l.more.is_empty());
        // its rate under it, small (the face is the wave's)
        let px = pen.px();
        if l.r / px > 16.0 {
            let rate = if l.sync == "free" { format!("{} Hz", fmt_rate(l.rate)) } else { l.sync.clone() };
            pen.text(l.x, l.y + l.r + 3.0 * px, &rate, 9.0, alpha(pal().green, 0.9), Align2::CENTER_TOP);
        }
    }
    // one line to each part it turns
    let mut drawn: Vec<Part> = Vec::new();
    for t in l.more.iter().map(|k| k.to) {
        if drawn.contains(&t) { continue }
        drawn.push(t);
        let Some(b) = part_point(w, t) else { continue };
        let (dx, dy) = (b.0 - l.x, b.1 - l.y);
        let d = dx.hypot(dy).max(1e-9);
        let a = (l.x + dx / d * l.r, l.y + dy / d * l.r);
        if pen.visible_seg(a.0, a.1, b.0, b.1, 6.0) {
            pen.dashed(a.0, a.1, b.0, b.1, 1.0, alpha(pal().green, 0.6), 2.0, 3.0, 0.0);
            pen.fill(b.0, b.1, 2.0 * pen.px(), pal().green);
        }
    }
}

/// hitWindow arcs: where each arm meets each pad, shown when asked for or for a selected arm or pad.
pub fn draw_windows(pen: &Pen, w: &World, show: impl Fn(u32, u32) -> bool) {
    for arm in &w.arms {
        let c = &w.cogs[arm.cog_ix];
        for pad in &w.pads {
            if !show(arm.id, pad.id) {
                continue;
            }
            let Some((beta, half, s)) = cogs_sim::sim::hit_window(c, arm, pad) else { continue };
            pen.arc(c.x, c.y, s, beta - half, beta + half, 1.0, pal().faint);
            if c.w != 0.0 {
                let e = if c.w > 0.0 { beta - half } else { beta + half };
                pen.line(c.x, c.y, c.x + e.cos() * s, c.y + e.sin() * s, 1.0, pal().faint);
            }
        }
    }
}

/// The machine, in stage.js draw()'s order.
pub fn draw_world(pen: &Pen, w: &World, marks: &Marks, windows: impl Fn(u32, u32) -> bool) {
    draw_world_cached(pen, w, marks, windows, None);
}

/// Draw the machine, reusing pre-tessellated cog and FX field meshes when `cache` is provided.
pub fn draw_world_cached(pen: &Pen, w: &World, marks: &Marks, windows: impl Fn(u32, u32) -> bool, mut cache: Option<&mut WorldMeshCache>) {
    if let Some(c) = cache.as_deref_mut() {
        if c.fields.len() > w.fields.len() + 16 { c.fields.clear(); }
        if c.cogs.len() > w.cogs.len() + 32 { c.cogs.clear(); }
    }
    if let Some(c) = cache.as_deref_mut() {
        let mut fields_mesh = Mesh::default();
        let mut vis_fields = Vec::with_capacity(w.fields.len());
        for f in &w.fields {
            if pen.visible_circle(f.x, f.y, f.r, 32.0) {
                let center = pen.at(f.x, f.y);
                let entry = c.field_entry(f, pen.s);
                append_translated(&mut fields_mesh, &entry.mesh, center.x, center.y);
                vis_fields.push(f);
            }
        }
        if !fields_mesh.indices.is_empty() {
            pen.p.add(Shape::mesh(fields_mesh));
        }
        for f in vis_fields {
            draw_field_overlay(pen, f);
        }
    } else {
        for f in &w.fields {
            if pen.visible_circle(f.x, f.y, f.r, 32.0) {
                draw_field(pen, f);
            }
        }
    }
    for p in &w.pits {
        if pen.visible_circle(p.x, p.y, p.w * 0.5, 8.0) {
            draw_pit(pen, p.x, p.y, p.w, p.flash);
        }
    }
    let mut order: Vec<usize> = (0..w.cogs.len())
        .filter(|&i| {
            let c = &w.cogs[i];
            pen.visible_circle(c.x, c.y, c.radius() + 4.0, 48.0)
        })
        .collect();
    order.sort_by(|a, b| w.cogs[*a].layer.partial_cmp(&w.cogs[*b].layer).unwrap_or(std::cmp::Ordering::Equal));
    for i in order {
        if let Some(c) = cache.as_deref_mut() {
            draw_cog_cached(pen, &w.cogs[i], w.render_th(i), marks, c);
        } else {
            draw_cog(pen, &w.cogs[i], w.render_th(i), marks);
        }
    }
    for (i, b) in w.belts.iter().enumerate() {
        if let Some(l) = w.belt_lines(i) {
            if l.iter().any(|seg| pen.visible_seg(seg[0], seg[1], seg[2], seg[3], 6.0)) {
                let a = &w.cogs[b.a_ix];
                draw_belt(pen, &l, w.render_th(b.a_ix) * (a.radius() + 3.0));
            }
        }
    }
    draw_windows(pen, w, windows);
    let str_pad = pen.len(8.0) + 8.0;
    for s in &w.strings {
        if pen.visible_seg(s.x1, s.y1, s.x2, s.y2, str_pad) {
            draw_string(pen, s);
        }
    }
    for r in &w.readers {
        if pen.visible_seg(r.x1, r.y1, r.x2, r.y2, 10.0) {
            draw_reader(pen, r.x1, r.y1, r.x2, r.y2, r.tines, r.flash);
        }
    }
    for p in &w.pads {
        if pen.visible_circle(p.x, p.y, p.r, 48.0) {
            draw_pad(pen, p.x, p.y, p.r, p.voice.kind, p.flash, p.last_v, w.s.v_ref);
        }
    }
    for a in &w.arms {
        let c = &w.cogs[a.cog_ix];
        if pen.visible_circle(c.x, c.y, a.r0 + a.len, 8.0) {
            draw_arm(pen, c.x, c.y, w.render_th(a.cog_ix) + a.a, a.r0, a.len, arm_bend(a.bend_t, a.bend_a, pen.now), a.flash);
        }
    }
    for m in &w.cams {
        let c = &w.cogs[m.cog_ix];
        if pen.visible_circle(c.x, c.y, cam_rb(c) + 18.0, 8.0) {
            draw_cam(pen, m, c, w.render_th(m.cog_ix));
        }
    }
    for m in &w.cams {
        let a = cam_tip(m, &w.cogs[m.cog_ix], w.render_th(m.cog_ix));
        // one line to each part it turns, however many of its macros
        let mut drawn: Vec<Part> = Vec::new();
        for t in m.to.map(Part::Reader).into_iter().chain(m.more.iter().map(|l| l.to)) {
            if drawn.contains(&t) { continue }
            drawn.push(t);
            let Some(b) = part_point(w, t) else { continue };
            if pen.visible_seg(a.0, a.1, b.0, b.1, 6.0) {
                let live = w.voice(t).map(|v| v.kind) == Some(VoiceKind::Wave);
                pen.dashed(a.0, a.1, b.0, b.1, 1.0, alpha(pal().sel, if live { 0.7 } else { 0.3 }), 2.0, 3.0, 0.0);
                pen.fill(b.0, b.1, 2.0 * pen.px(), pal().sel);
            }
        }
    }
    let big = w.s.zoom >= 1.2;
    for p in &w.pits {
        if !pen.visible_circle(p.x, p.y, p.w * 0.5, 20.0) {
            continue;
        }
        for b in &p.balls {
            let q = cogs_sim::pit::ball_at(b, pen.now);
            if pen.visible_circle(q.0, q.1, b.r, 16.0) {
                draw_ball(pen, q.0, q.1, b.r, b.note, b.flash, big);
            }
        }
    }
    for pr in &w.probes {
        draw_probe(pen, w, pr);
    }
    for l in &w.lfos {
        draw_lfo(pen, w, l);
    }
}

// ---------- the shelf's pictures ----------
pub const PARTS: [&str; 15] = ["motor", "cog", "disc", "deck", "arm", "belt", "pad", "string", "reader", "comb", "cam", "sphere", "probe", "lfo", "field"];
pub fn icon_scale(kind: &str) -> f64 {
    match kind {
        "disc" | "deck" => 0.235,
        "cog" | "motor" => 0.82,
        "pad" => 1.3,
        _ => 0.8,
    }
}
pub fn model_cog(kind: &str) -> Cog {
    let mut c = Cog {
        id: 0, x: 0.0, y: 0.0, n: 12.0, motor: None, layer: 0.0, th: 0.13, th0: 0.0, tooth: 0.0, track: None, free: false, w: 0.0, k: None, jam: false,
        turns: 0.0, driver: None, scrub: None,
    };
    match kind {
        "motor" => {
            c.motor = Some(cogs_sim::Motor { rpm: 30.0, revs: 0.0 });
            c.w = 1.0;
        }
        "disc" => {
            c.n = 48.0;
            c.th = 0.3;
            let mut t = Track { root: 9.0, octave: 3.0, range: 1.0, scale: cogs_sim::scale_ix("minpent").unwrap(), div: 8.0, ..Default::default() };
            for (ring, a) in [(0.0, 0.0), (2.0, 1.57), (4.0, 3.93), (3.0, 5.5), (1.0, 2.36)] {
                t.dots.push(cogs_sim::Dot::new(ring, a));
            }
            c.track = Some(t);
        }
        "deck" => {
            c.n = 48.0;
            c.th = 0.3;
            c.track = Some(cogs_sim::deck_track());
        }
        _ => {}
    }
    let _ = SCALES;
    c
}
/// A part as its picture, about 50 px across at scale 1, centred on the pen's origin.
pub fn draw_part_icon(pen: &Pen, kind: &str) {
    let px = pen.px();
    let m = Marks::default();
    match kind {
        "motor" | "cog" | "disc" | "deck" => {
            let c = model_cog(kind);
            draw_cog(pen, &c, c.th, &m);
        }
        "arm" => draw_arm(pen, -14.0, 14.0, -PI / 4.0, 0.0, 40.0, 0.0, f64::NEG_INFINITY),
        "cam" => {
            let mut c = model_cog("cog");
            c.y = 4.0;
            c.th = 0.0;
            let mut cam = cogs_sim::motion::new_cam(0);
            cam.ang = -PI / 2.0;
            cam.set_shape("ramp up");
            draw_cog(pen, &c, 0.0, &m);
            draw_cam(pen, &cam, &c, 0.0);
        }
        "probe" => {
            pen.circle(-8.0, 6.0, 12.0, 1.0, pal().dim);
            let q = (-8.0 + (-1.0f64).cos() * 10.0, 6.0 + (-1.0f64).sin() * 10.0);
            pen.circle(q.0, q.1, 3.0, 1.0, pal().sel);
            pen.line(q.0 - 5.0, q.1, q.0 + 5.0, q.1, 1.0, pal().sel);
            pen.line(q.0, q.1 - 5.0, q.0, q.1 + 5.0, 1.0, pal().sel);
            pen.line(16.0, -12.0, 16.0, 18.0, 1.0, pal().sel);
            pen.line(13.0, q.1, 19.0, q.1, 1.0, pal().sel);
            pen.dashed(q.0, q.1, 16.0, q.1, 1.0, pal().sel, 2.0, 3.0, 0.0);
        }
        "field" => {
            pen.radial(0.0, 0.0, 22.0, &[(0.0, alpha(pal().blue, 0.45)), (0.5, alpha(pal().blue, 0.25)), (1.0, alpha(pal().blue, 0.0))]);
            let w = (1.2 * pen.s) as f32;
            pen.circle(0.0, 0.0, 7.0, w, alpha(pal().blue, 1.0));
            field_glyph(pen, "delay", 0.0, 0.0, 5.0, w, alpha(pal().blue, 1.0));
        }
        "pad" => draw_pad(pen, 0.0, 0.0, 11.0, VoiceKind::Kick, f64::NEG_INFINITY, 0.0, 500.0),
        "lfo" => {
            let mut l = cogs_sim::lfo::new_lfo(0, 0.0, 0.0);
            l.r = 20.0;
            lfo_face(pen, &l, 0.15, true);
        }
        "belt" => {
            pen.circle(-12.0, 0.0, 9.0, 1.0, pal().dim);
            pen.circle(14.0, 0.0, 6.0, 1.0, pal().dim);
            let w = (1.5 * pen.s) as f32;
            let d = (3.0 * pen.s) as f32;
            pen.dashed(-12.0, -9.0, 14.0, -6.0, w, pal().dim, d, d, 0.0);
            pen.dashed(-12.0, 9.0, 14.0, 6.0, w, pal().dim, d, d, 0.0);
        }
        "string" => {
            let s = Str {
                id: 0, x1: -20.0, y1: 14.0, x2: 20.0, y2: -14.0, kind: "string".into(), f200: 220.0, quant: true, decay: 1.0, damp: 0.5, hard: 0.5, level: 1.0,
                vel_sense: 0.5, hits: 0, last_v: 0.0, last_u: 0.5, flash: f64::NEG_INFINITY,
            };
            draw_string(pen, &s);
        }
        "sphere" => {
            draw_pit(pen, 0.0, 0.0, 40.0, f64::NEG_INFINITY);
            pen.dashed(-8.0, 8.0, 6.0, -17.0, 1.0, pal().dim, 2.0, 2.0, 0.0);
            pen.dashed(6.0, -17.0, 13.0, -3.0, 1.0, pal().dim, 2.0, 2.0, 0.0);
            let a = -PI / 2.0 + 0.33;
            pen.arc(0.0, 0.0, 20.0, a - 0.3, a + 0.3, 1.5, pal().hot);
            for (x, y, m) in [(-7.0, 8.0, 48), (11.0, -2.0, 60), (4.0, 11.0, 72)] {
                draw_ball(pen, x, y, ball_r(m) * 0.42, m, f64::NEG_INFINITY, false);
            }
        }
        _ => draw_reader(pen, -17.0, 17.0, 17.0, -17.0, if kind == "comb" { 6.0 } else { 0.0 }, f64::NEG_INFINITY),
    }
    let _ = px;
}
