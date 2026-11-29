//! The palette (the current theme's, `pal()`: see theme.rs), and a pen an egui painter with the stage's world→screen transform, drawing as the JS
//! canvas does (widths in screen px, lengths in world units).

use egui::{epaint::Mesh, pos2, Color32, Painter, Pos2, Shape, Stroke, Vec2};
use std::f64::consts::TAU;

pub use super::theme::{pal, Theme};

/// The old names, Nord's colours whatever the theme: kept so code written against them still builds until it is
/// converted.
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const BG: Color32 = Color32::from_rgb(0x2e, 0x34, 0x40); // nord0
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const FG: Color32 = Color32::from_rgb(0xd8, 0xde, 0xe9); // nord4
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const BRIGHT: Color32 = Color32::from_rgb(0xe5, 0xe9, 0xf0); // nord5
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const DIM: Color32 = Color32::from_rgb(0x61, 0x6e, 0x88); // nord3, brightened
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const FAINT: Color32 = Color32::from_rgb(0x36, 0x3c, 0x4a); // between nord0 and nord1
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const LINE: Color32 = Color32::from_rgb(0x43, 0x4c, 0x5e); // nord2
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const ACCENT: Color32 = Color32::from_rgb(0xd0, 0x87, 0x70); // nord12
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const HOT: Color32 = Color32::from_rgb(0xeb, 0xcb, 0x8b); // nord13
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const SEL: Color32 = Color32::from_rgb(0x88, 0xc0, 0xd0); // nord8
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const BAD: Color32 = Color32::from_rgb(0xbf, 0x61, 0x6a); // nord11
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const READ: Color32 = Color32::from_rgb(0x8f, 0xbc, 0xbb); // nord7
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const PAD: Color32 = Color32::from_rgb(0x3b, 0x42, 0x52); // nord1
/// The darkest well: text fields, graph backgrounds (nord0, darker).
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const DEEP: Color32 = Color32::from_rgb(0x24, 0x29, 0x33);
/// Captions and quiet labels: between nord3 and nord4.
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const CAPTION: Color32 = Color32::from_rgb(0x8f, 0x9b, 0xb3);
/// Raised and pressed fills: nord3 and a step above it.
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const RAISE: Color32 = Color32::from_rgb(0x4c, 0x56, 0x6a);
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const RAISE2: Color32 = Color32::from_rgb(0x5a, 0x65, 0x7c);
/// Text on an accent fill: nord0.
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const INK: Color32 = Color32::from_rgb(0x2e, 0x34, 0x40);
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const ORANGE: Color32 = Color32::from_rgb(0xd0, 0x87, 0x70); // nord12
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const GREEN: Color32 = Color32::from_rgb(0xa3, 0xbe, 0x8c); // nord14
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const PURPLE: Color32 = Color32::from_rgb(0xb4, 0x8e, 0xad); // nord15
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const BLUE: Color32 = Color32::from_rgb(0x81, 0xa1, 0xc1); // nord9
#[deprecated(note = "the palette is themed: use pal().<role> (cogs-rs/tools/theme_convert.py converts)")]
pub const DEEPBLUE: Color32 = Color32::from_rgb(0x5e, 0x81, 0xac); // nord10

/// A colour at alpha a (premultiplied, as egui keeps them).
#[inline]
pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}
pub fn hex_a(hex: u32, a: f32) -> Color32 {
    alpha(Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8), a)
}

#[derive(Clone)]
pub struct Pen<'a> {
    pub p: &'a Painter,
    /// screen = world × s + o
    pub s: f64,
    pub ox: f64,
    pub oy: f64,
    /// The heard time, for glows and ripples.
    pub now: f64,
}

impl<'a> Pen<'a> {
    pub fn new(p: &'a Painter, s: f64, ox: f64, oy: f64, now: f64) -> Self {
        Pen { p, s, ox, oy, now }
    }
    #[inline]
    pub fn at(&self, x: f64, y: f64) -> Pos2 {
        pos2((x * self.s + self.ox) as f32, (y * self.s + self.oy) as f32)
    }
    /// A world length on screen.
    #[inline]
    pub fn len(&self, l: f64) -> f32 {
        (l * self.s) as f32
    }
    /// One screen px in world units (the JS PX).
    #[inline]
    pub fn px(&self) -> f64 {
        1.0 / self.s
    }
    /// True if a world-space circle (with extra screen-px margin `pad_px`) intersects the painter clip rect.
    #[inline]
    pub fn visible_circle(&self, x: f64, y: f64, r: f64, pad_px: f32) -> bool {
        let clip = self.p.clip_rect();
        let c = self.at(x, y);
        let rs = self.len(r.max(0.0)) + pad_px;
        c.x + rs >= clip.min.x && c.x - rs <= clip.max.x && c.y + rs >= clip.min.y && c.y - rs <= clip.max.y
    }
    /// True if a world-space segment's AABB (with extra screen-px margin `pad_px`) intersects the painter clip rect.
    #[inline]
    pub fn visible_seg(&self, x1: f64, y1: f64, x2: f64, y2: f64, pad_px: f32) -> bool {
        let clip = self.p.clip_rect();
        let a = self.at(x1, y1);
        let b = self.at(x2, y2);
        a.x.max(b.x) + pad_px >= clip.min.x
            && a.x.min(b.x) - pad_px <= clip.max.x
            && a.y.max(b.y) + pad_px >= clip.min.y
            && a.y.min(b.y) - pad_px <= clip.max.y
    }
    /// glow(t): a flash's light, fading over 120 ms.
    pub fn glow(&self, t: f64) -> f64 {
        if !t.is_finite() || self.now < t { 0.0 } else { (-(self.now - t) / 0.12).exp() }
    }
    /// hot(t, base): lit while the flash lasts.
    pub fn hot(&self, t: f64, base: Color32) -> Color32 {
        let e = self.glow(t);
        if e <= 0.03 { base } else { alpha(pal().hot, (0.35 + 0.65 * e) as f32) }
    }

    pub fn line(&self, x1: f64, y1: f64, x2: f64, y2: f64, w: f32, c: Color32) {
        self.p.line_segment([self.at(x1, y1), self.at(x2, y2)], Stroke::new(w, c));
    }
    /// Direct anti-aliased feathered mesh for a straight dashed segment (1 Mesh instead of N separate LineSegment shapes).
    pub fn dashed(&self, x1: f64, y1: f64, x2: f64, y2: f64, w: f32, c: Color32, dash: f32, gap: f32, offset: f32) {
        let a = self.at(x1, y1);
        let b = self.at(x2, y2);
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        let period = dash + gap;
        if len <= 1e-4 || w <= 0.0 || c.a() == 0 || dash <= 0.0 || period <= 1e-4 {
            return;
        }
        let inv = 1.0 / len;
        let (ux, uy) = (dx * inv, dy * inv);
        let (nx, ny) = (-uy, ux);
        let ppp = self.p.ctx().pixels_per_point().max(0.5);
        let f = 1.0 / ppp;
        let est = ((len / period) as usize) + 2;
        let mut m = Mesh::default();
        let mut pos = -offset.rem_euclid(period);
        if w > f {
            let hi = 0.5 * (w - f);
            let ho = 0.5 * (w + f);
            m.vertices.reserve(est * 8);
            m.indices.reserve(est * 18);
            let (inx, iny) = (nx * hi, ny * hi);
            let (onx, ony) = (nx * ho, ny * ho);
            while pos < len {
                let d0 = pos.max(0.0);
                let d1 = (pos + dash).min(len);
                if d1 > d0 + 1e-4 {
                    let base = m.vertices.len() as u32;
                    let (p0x, p0y) = (a.x + ux * d0, a.y + uy * d0);
                    let (p1x, p1y) = (a.x + ux * d1, a.y + uy * d1);
                    m.colored_vertex(pos2(p0x - onx, p0y - ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p0x - inx, p0y - iny), c);
                    m.colored_vertex(pos2(p0x + inx, p0y + iny), c);
                    m.colored_vertex(pos2(p0x + onx, p0y + ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p1x - onx, p1y - ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p1x - inx, p1y - iny), c);
                    m.colored_vertex(pos2(p1x + inx, p1y + iny), c);
                    m.colored_vertex(pos2(p1x + onx, p1y + ony), Color32::TRANSPARENT);
                    for k in 0..3u32 {
                        m.add_triangle(base + k, base + k + 1, base + k + 4);
                        m.add_triangle(base + k + 1, base + k + 5, base + k + 4);
                    }
                }
                pos += period;
            }
        } else {
            let cc = c.gamma_multiply((w / f).clamp(0.0, 1.0));
            let (onx, ony) = (nx * f, ny * f);
            m.vertices.reserve(est * 6);
            m.indices.reserve(est * 12);
            while pos < len {
                let d0 = pos.max(0.0);
                let d1 = (pos + dash).min(len);
                if d1 > d0 + 1e-4 {
                    let base = m.vertices.len() as u32;
                    let (p0x, p0y) = (a.x + ux * d0, a.y + uy * d0);
                    let (p1x, p1y) = (a.x + ux * d1, a.y + uy * d1);
                    m.colored_vertex(pos2(p0x - onx, p0y - ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p0x, p0y), cc);
                    m.colored_vertex(pos2(p0x + onx, p0y + ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p1x - onx, p1y - ony), Color32::TRANSPARENT);
                    m.colored_vertex(pos2(p1x, p1y), cc);
                    m.colored_vertex(pos2(p1x + onx, p1y + ony), Color32::TRANSPARENT);
                    m.add_triangle(base, base + 1, base + 3);
                    m.add_triangle(base + 1, base + 4, base + 3);
                    m.add_triangle(base + 1, base + 2, base + 4);
                    m.add_triangle(base + 2, base + 5, base + 4);
                }
                pos += period;
            }
        }
        if !m.indices.is_empty() {
            self.p.add(Shape::mesh(m));
        }
    }
    pub fn circle(&self, x: f64, y: f64, r: f64, w: f32, c: Color32) {
        self.p.circle_stroke(self.at(x, y), self.len(r.max(0.0)), Stroke::new(w, c));
    }
    pub fn fill(&self, x: f64, y: f64, r: f64, c: Color32) {
        self.p.circle_filled(self.at(x, y), self.len(r.max(0.0)), c);
    }
    pub fn dashed_circle(&self, x: f64, y: f64, r: f64, w: f32, c: Color32, dash: f32, gap: f32) {
        let pts = self.arc_pts(x, y, r, 0.0, TAU);
        self.p.extend(Shape::dashed_line(&pts, Stroke::new(w, c), dash, gap));
    }
    /// Points along an arc, fine enough on screen (uses rotation recurrence: 2 trig calls total).
    pub fn arc_pts(&self, x: f64, y: f64, r: f64, a0: f64, a1: f64) -> Vec<Pos2> {
        let rs = (r * self.s).abs();
        let n = (((a1 - a0).abs() * rs / 3.0).ceil() as usize).clamp(4, 720);
        let mut pts = Vec::with_capacity(n + 1);
        let da = (a1 - a0) / n as f64;
        let (dc, ds) = (da.cos(), da.sin());
        let (mut ca, mut sa) = (a0.cos(), a0.sin());
        let cx = x * self.s + self.ox;
        let cy = y * self.s + self.oy;
        let r_s = r * self.s;
        for i in 0..=n {
            if i == n {
                pts.push(pos2((cx + a1.cos() * r_s) as f32, (cy + a1.sin() * r_s) as f32));
            } else {
                pts.push(pos2((cx + ca * r_s) as f32, (cy + sa * r_s) as f32));
                let nca = ca * dc - sa * ds;
                sa = sa * dc + ca * ds;
                ca = nca;
            }
        }
        pts
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, a0: f64, a1: f64, w: f32, c: Color32) {
        self.p.add(Shape::line(self.arc_pts(x, y, r, a0, a1), Stroke::new(w, c)));
    }
    pub fn poly(&self, pts: Vec<Pos2>, w: f32, c: Color32) {
        self.p.add(Shape::line(pts, Stroke::new(w, c)));
    }
    pub fn closed(&self, pts: Vec<Pos2>, w: f32, c: Color32) {
        self.p.add(Shape::closed_line(pts, Stroke::new(w, c)));
    }
    /// A filled ring between radii r0 and r1.
    pub fn annulus(&self, x: f64, y: f64, r0: f64, r1: f64, c: Color32) {
        let (r0, r1) = (r0.max(0.0), r1.max(0.0));
        let rs = self.len(r1);
        let n = ((rs * 0.6).ceil() as usize).clamp(24, 360);
        let mut m = Mesh::default();
        m.vertices.reserve(2 * (n + 1));
        m.indices.reserve(6 * n);
        let da = TAU / n as f64;
        let (dc, ds) = (da.cos(), da.sin());
        let (mut ca, mut sa) = (1.0f64, 0.0f64);
        for i in 0..=n {
            let (cv, sv) = if i == n { (1.0, 0.0) } else { (ca, sa) };
            m.colored_vertex(self.at(x + cv * r0, y + sv * r0), c);
            m.colored_vertex(self.at(x + cv * r1, y + sv * r1), c);
            let nca = ca * dc - sa * ds;
            sa = sa * dc + ca * ds;
            ca = nca;
        }
        for i in 0..n as u32 {
            let k = 2 * i;
            m.add_triangle(k, k + 1, k + 2);
            m.add_triangle(k + 1, k + 3, k + 2);
        }
        self.p.add(Shape::mesh(m));
    }
    /// Append a direct anti-aliased feathered stroke circle centred at `(0, 0)` with screen-space radius `rs`.
    pub fn append_feathered_circle(m: &mut Mesh, rs: f32, w: f32, ppp: f32, c: Color32) {
        if rs <= 0.25 || w <= 0.0 || c.a() == 0 { return; }
        let f = 1.0 / ppp.max(0.5);
        // Sub-pixel chord sagitta tolerance (~0.30 physical px)
        let tol = (0.30 / ppp.max(1.0)).max(0.10);
        let cos_a = (1.0 - tol / rs.max(1.0)).clamp(-1.0, 1.0) as f64;
        let n = ((std::f64::consts::PI / cos_a.acos()).ceil() as usize).clamp(24, 128);
        let da = TAU / n as f64;
        let (dc, ds) = (da.cos(), da.sin());
        let (mut ca, mut sa) = (1.0f64, 0.0f64);
        let base = m.vertices.len() as u32;
        let n32 = n as u32;
        if w > f {
            let hi = 0.5 * (w - f);
            let ho = 0.5 * (w + f);
            let r0 = (rs - ho).max(0.0);
            let r1 = (rs - hi).max(0.0);
            let r2 = rs + hi;
            let r3 = rs + ho;
            m.vertices.reserve(4 * n);
            m.indices.reserve(18 * n);
            for _ in 0..n {
                let (cx, sy) = (ca as f32, sa as f32);
                m.colored_vertex(pos2(cx * r0, sy * r0), Color32::TRANSPARENT);
                m.colored_vertex(pos2(cx * r1, sy * r1), c);
                m.colored_vertex(pos2(cx * r2, sy * r2), c);
                m.colored_vertex(pos2(cx * r3, sy * r3), Color32::TRANSPARENT);
                let nca = ca * dc - sa * ds;
                sa = sa * dc + ca * ds;
                ca = nca;
            }
            for i in 0..n32 {
                let j = (i + 1) % n32;
                let a = base + 4 * i;
                let b = base + 4 * j;
                for k in 0..3u32 {
                    m.add_triangle(a + k, a + k + 1, b + k);
                    m.add_triangle(a + k + 1, b + k + 1, b + k);
                }
            }
        } else {
            let cc = c.gamma_multiply((w / f).clamp(0.0, 1.0));
            let r0 = (rs - f).max(0.0);
            let r1 = rs;
            let r2 = rs + f;
            m.vertices.reserve(3 * n);
            m.indices.reserve(12 * n);
            for _ in 0..n {
                let (cx, sy) = (ca as f32, sa as f32);
                m.colored_vertex(pos2(cx * r0, sy * r0), Color32::TRANSPARENT);
                m.colored_vertex(pos2(cx * r1, sy * r1), cc);
                m.colored_vertex(pos2(cx * r2, sy * r2), Color32::TRANSPARENT);
                let nca = ca * dc - sa * ds;
                sa = sa * dc + ca * ds;
                ca = nca;
            }
            for i in 0..n32 {
                let j = (i + 1) % n32;
                let a = base + 3 * i;
                let b = base + 3 * j;
                m.add_triangle(a, a + 1, b);
                m.add_triangle(a + 1, b + 1, b);
                m.add_triangle(a + 1, a + 2, b + 1);
                m.add_triangle(a + 2, b + 2, b + 1);
            }
        }
    }
    /// Append a direct anti-aliased feathered line segment in screen coordinates into `m`.
    pub fn append_feathered_seg(m: &mut Mesh, a: Pos2, b: Pos2, w: f32, ppp: f32, c: Color32) {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len <= 1e-4 || w <= 0.0 || c.a() == 0 { return; }
        let inv = 1.0 / len;
        let (nx, ny) = (-dy * inv, dx * inv);
        let f = 1.0 / ppp.max(0.5);
        let base = m.vertices.len() as u32;
        if w > f {
            let hi = 0.5 * (w - f);
            let ho = 0.5 * (w + f);
            let (inx, iny) = (nx * hi, ny * hi);
            let (onx, ony) = (nx * ho, ny * ho);
            m.colored_vertex(pos2(a.x - onx, a.y - ony), Color32::TRANSPARENT);
            m.colored_vertex(pos2(a.x - inx, a.y - iny), c);
            m.colored_vertex(pos2(a.x + inx, a.y + iny), c);
            m.colored_vertex(pos2(a.x + onx, a.y + ony), Color32::TRANSPARENT);
            m.colored_vertex(pos2(b.x - onx, b.y - ony), Color32::TRANSPARENT);
            m.colored_vertex(pos2(b.x - inx, b.y - iny), c);
            m.colored_vertex(pos2(b.x + inx, b.y + iny), c);
            m.colored_vertex(pos2(b.x + onx, b.y + ony), Color32::TRANSPARENT);
            for k in 0..3u32 {
                m.add_triangle(base + k, base + k + 1, base + k + 4);
                m.add_triangle(base + k + 1, base + k + 5, base + k + 4);
            }
        } else {
            let cc = c.gamma_multiply((w / f).clamp(0.0, 1.0));
            let (onx, ony) = (nx * f, ny * f);
            m.colored_vertex(pos2(a.x - onx, a.y - ony), Color32::TRANSPARENT);
            m.colored_vertex(a, cc);
            m.colored_vertex(pos2(a.x + onx, a.y + ony), Color32::TRANSPARENT);
            m.colored_vertex(pos2(b.x - onx, b.y - ony), Color32::TRANSPARENT);
            m.colored_vertex(b, cc);
            m.colored_vertex(pos2(b.x + onx, b.y + ony), Color32::TRANSPARENT);
            m.add_triangle(base, base + 1, base + 3);
            m.add_triangle(base + 1, base + 4, base + 3);
            m.add_triangle(base + 1, base + 2, base + 4);
            m.add_triangle(base + 2, base + 5, base + 4);
        }
    }
    /// Build a radial glow mesh centred at `center` with screen-space radius `rs`.
    pub fn build_radial_mesh(center: Pos2, rs: f32, stops: &[(f64, Color32)]) -> Option<Mesh> {
        let skip = if stops[0].0 == 0.0 { 1 } else { 0 };
        let rings = &stops[skip..];
        if rings.is_empty() {
            return None;
        }
        let n = ((rs * 0.25).ceil() as usize).clamp(24, 64);
        let mut unit = [(0.0f32, 0.0f32); 256];
        let da = TAU / n as f64;
        let (dc, ds) = (da.cos(), da.sin());
        let (mut ca, mut sa) = (1.0f64, 0.0f64);
        for u in &mut unit[..n] {
            *u = (ca as f32 * rs, sa as f32 * rs);
            let nca = ca * dc - sa * ds;
            sa = sa * dc + ca * ds;
            ca = nca;
        }
        let nr = rings.len();
        let mut m = Mesh::default();
        m.vertices.reserve(1 + nr * n);
        m.indices.reserve(3 * n + 6 * (nr - 1) * n);
        let c0 = 0u32;
        m.colored_vertex(center, stops[0].1);
        let mut ring_start = [0u32; 16];
        let nr_capped = nr.min(16);
        for (ri, &(f, col)) in rings[..nr_capped].iter().enumerate() {
            ring_start[ri] = m.vertices.len() as u32;
            let ff = f as f32;
            for &(ux, uy) in &unit[..n] {
                m.colored_vertex(pos2(center.x + ux * ff, center.y + uy * ff), col);
            }
        }
        let n32 = n as u32;
        for i in 0..n32 {
            m.add_triangle(c0, ring_start[0] + i, ring_start[0] + (i + 1) % n32);
        }
        for w in ring_start[..nr_capped].windows(2) {
            let (a, b) = (w[0], w[1]);
            for i in 0..n32 {
                let j = (i + 1) % n32;
                m.add_triangle(a + i, b + i, b + j);
                m.add_triangle(a + i, b + j, a + j);
            }
        }
        Some(m)
    }
    /// A radial glow: colour stops (fraction of r, colour) from the centre out.
    pub fn radial(&self, x: f64, y: f64, r: f64, stops: &[(f64, Color32)]) {
        if let Some(m) = Self::build_radial_mesh(self.at(x, y), self.len(r), stops) {
            self.p.add(Shape::mesh(m));
        }
    }
    pub fn text(&self, x: f64, y: f64, s: &str, size: f32, c: Color32, align: egui::Align2) {
        if size < 1.0 {
            return;
        }
        self.p.text(self.at(x, y), align, s, egui::FontId::monospace(size), c);
    }
    /// A quadratic curve from a through control q to b.
    pub fn quad(&self, a: (f64, f64), q: (f64, f64), b: (f64, f64), w: f32, c: Color32) {
        let n = 16;
        let pts = (0..=n).map(|i| {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            self.at(u * u * a.0 + 2.0 * u * t * q.0 + t * t * b.0, u * u * a.1 + 2.0 * u * t * q.1 + t * t * b.1)
        }).collect();
        self.poly(pts, w, c);
    }
    pub fn offset(&self) -> Vec2 {
        Vec2::new(self.ox as f32, self.oy as f32)
    }
}
