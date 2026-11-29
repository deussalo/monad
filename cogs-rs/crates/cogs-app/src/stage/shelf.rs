//! phone.js: the shelf of parts (a tray wider than the phone: a sideways drag scrolls it, a drag up carries a part in),
//! the glyph (tap: play or pause; hold: the panel), the thumb row of buttons over the shelf, the readout strip, and
//! copy and paste.

use super::draw::*;
use super::gesture::{box_select, sel_of, Btn, Gesture};
use super::*;
use cogs_sim::PartRef;
use egui::{vec2, Align2, FontId, Stroke};
use serde_json::{json, Value};

/// A resize's standing against the cog ratio snap holds it to.
pub(super) struct RatioLine {
    /// For the hint strip.
    pub text: String,
    /// For the tag on the stage.
    pub big: String,
    pub small: String,
    pub snapped: bool,
    pub other: u32,
}
/// A ratio as a plain fraction when it is one ("1/3", "4", "3/2"), else to two places.
fn frac_text(x: f64) -> String {
    for d in 1..=8 {
        let n = (x * d as f64).round();
        if n >= 1.0 && (n / d as f64 - x).abs() < 1e-6 {
            return if d == 1 { format!("{n}") } else { format!("{n}/{d}") };
        }
    }
    format!("{x:.2}")
}

const SLOT_MIN: f64 = 58.0;
const FLING_MS: f64 = 0.26;

/// Pre-tessellated static shelf part icons, rebuilt only when theme or pixels_per_point changes.
#[derive(Default)]
pub(super) struct ShelfCache {
    key: Option<(usize, u32)>,
    icons: Vec<egui::epaint::Mesh>,
}

impl ShelfCache {
    fn ensure(&mut self, ctx: &egui::Context, theme_ix: usize, ppp: f32) {
        let key = (theme_ix, ppp.to_bits());
        if self.key == Some(key) && self.icons.len() == PARTS.len() {
            return;
        }
        self.icons.clear();
        self.icons.reserve(PARTS.len());
        let scratch = egui::Context::default();
        for kind in PARTS {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_center_size(pos2(0.0, 0.0), vec2(256.0, 256.0))),
                ..Default::default()
            };
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            let full = scratch.run_ui(raw, |ui| {
                let p = ui.painter();
                let pen = Pen::new(p, icon_scale(kind), 0.0, 0.0, f64::NEG_INFINITY);
                draw_part_icon(&pen, kind);
            });
            let prims = ctx.tessellate(full.shapes, ppp);
            let mut merged = egui::epaint::Mesh::default();
            for prim in prims {
                if let egui::epaint::Primitive::Mesh(m) = prim.primitive {
                    if m.texture_id == merged.texture_id {
                        merged.append(m);
                    }
                }
            }
            self.icons.push(merged);
        }
        self.key = Some(key);
    }
}

impl Stage {
    pub(super) fn slot_w(&self) -> f64 {
        SLOT_MIN.max(self.cw / PARTS.len() as f64)
    }
    pub(super) fn shelf_max(&self) -> f64 {
        (self.slot_w() * PARTS.len() as f64 - self.cw).max(0.0)
    }
    pub(super) fn set_shelf_x(&mut self, x: f64) {
        self.shelf_x = x.clamp(0.0, self.shelf_max());
    }
    pub(super) fn slot_at(&self, x: f64) -> &'static str {
        let i = ((x + self.shelf_x) / self.slot_w()).floor().clamp(0.0, PARTS.len() as f64 - 1.0) as usize;
        PARTS[i]
    }
    pub(super) fn step_shelf(&mut self) {
        if let Some((v, t)) = self.shelf_fling {
            let dt = (self.now - t).min(0.05);
            let x = self.shelf_x + v * dt;
            self.set_shelf_x(x);
            let v = v * (-dt / FLING_MS).exp();
            self.shelf_fling = if v.abs() < 20.0 || self.shelf_x <= 0.0 || self.shelf_x >= self.shelf_max() { None } else { Some((v, self.now)) };
        }
        self.set_shelf_x(self.shelf_x);
    }
    fn glyph_at(&self) -> (f64, f64) {
        (self.cw - 32.0, self.shelf_top() - 32.0)
    }

    /// The selection's editor: a disc's notes, a voice's patch, a cam's shape.
    pub fn editor_mode(&self, w: &World) -> Option<&'static str> {
        match self.sel? {
            Sel::Cog(i) if w.cog(i).map_or(false, |c| c.is_deck()) => Some("deck"),
            Sel::Cog(i) if w.cog(i).map_or(false, |c| c.track.is_some()) => Some("notes"),
            Sel::Pad(_) | Sel::Reader(_) | Sel::Pit(_) => Some("patch"),
            Sel::Cam(_) => Some("shape"),
            _ => None,
        }
    }
    /// The thumb row: every button shown now, with its rect in stage coordinates.
    pub(super) fn buttons(&self, w: &World) -> Vec<(Btn, Rect)> {
        let mut out = Vec::new();
        let busy = self.io.busy || self.carrying;
        if busy {
            return out;
        }
        let r = |x: f64, y: f64, wd: f64| Rect::from_min_size(pos2(x as f32, y as f32), vec2(wd as f32, 44.0));
        let top = self.shelf_top() - 54.0;
        let mut x = 8.0;
        // a part whose bezel shows opens its settings from the bezel's middle; the others (a sphere) keep this button
        if self.editor_mode(w).is_some() && !self.hub_edits.get() {
            out.push((Btn::Edit, r(x, top, 44.0)));
            x += 44.0;
        }
        if matches!(self.sel, Some(Sel::Pit(_))) {
            out.push((Btn::Balls, r(x, top, 44.0)));
            x += 44.0;
        }
        if self.io.recording || self.io.can_record {
            out.push((Btn::Rec, r(x, top, 44.0)));
            x += 44.0;
        }
        if !self.zeroable(w).is_empty() {
            out.push((Btn::Zero, r(x, top, 44.0)));
        }
        let clip = self.shelf_top() - 102.0;
        let mut x = 8.0;
        // the bin takes their corner while a part is dragged
        let bin = self.bin_shown();
        if bin {
        } else if !self.group.is_empty() || matches!(self.sel, Some(s) if !matches!(s, Sel::Dot { .. })) {
            out.push((Btn::Copy, r(x, clip, 44.0)));
            x += 52.0;
        }
        if self.clip.is_some() && !bin {
            out.push((Btn::Paste, r(x, clip, 44.0)));
            x += 52.0;
        }
        if (self.sel.is_some() || !self.group.is_empty()) && !bin {
            out.push((Btn::Delete, r(x, clip, 44.0)));
        }
        let label = self.io.midi_label.unwrap_or("MIDI");
        let mw = (16.0 + 6.0 + 20.0 + label.len() as f64 * 7.8).clamp(44.0, 170.0);
        let mx = self.cw - 8.0 - mw;
        out.push((Btn::Midi, r(mx, clip, mw)));
        out.push((Btn::Fit, r(mx - 44.0, clip, 44.0)));
        out.push((Btn::Room, r(mx - 88.0, clip, 44.0)));
        out.push((Btn::Undo, r(self.cw - 106.0 - 88.0, top, 44.0)));
        out.push((Btn::Redo, r(self.cw - 106.0 - 44.0, top, 44.0)));
        out.push((Btn::Start, r(self.cw - 62.0 - 44.0, top, 44.0)));
        out
    }

    /// The chrome over the stage takes a press first: the shelf, the glyph, the buttons.
    pub(super) fn chrome_hit(&mut self, w: &World, s: (f64, f64)) -> Option<Gesture> {
        if s.1 >= self.shelf_top() {
            self.shelf_fling = None;
            return Some(Gesture::Shelf { s0: s, x0: self.shelf_x, kind: self.slot_at(s.0), mode: 0, inner: None, last: (s.0, self.now), v: 0.0 });
        }
        if dist(s, self.glyph_at()) < 26.0 {
            return Some(Gesture::Glyph);
        }
        let p = pos2(s.0 as f32, s.1 as f32);
        for (b, r) in self.buttons(w) {
            if r.contains(p) {
                return Some(Gesture::Button(b));
            }
        }
        let b = self.active_bezel(w)?;
        if b.leader.is_some() && dist(s, (b.cx, b.cy)) < b.r - b.bw {
            return Some(Gesture::Hub);
        }
        let i = Stage::bezel_hit(&b, s)?;
        let v0 = b.sectors[i].key.as_ref().map(|k| super::bezel::get(w, k)).unwrap_or(super::bezel::Val::N(0.0));
        let p = &b.sectors[i];
        let text = match &p.key {
            Some(_) => format!("{}: {}", p.label, p.format(&v0)),
            None => p.label.clone(),
        };
        // a labelled sector already shows its name and value; the room ring's icons need the words
        if !b.labels {
            self.say(text, true);
        }
        Some(Gesture::Bezel { i, v0, s0: s, owner: b.owner })
    }
    pub(super) fn press(&mut self, w: &mut World, b: Btn) {
        match b {
            Btn::Edit => match self.editor_mode(w) {
                Some("notes") => self.open_notes(w),
                Some("deck") => self.open_deck(w),
                Some(m) => self.out.push(StageOut::OpenEditor(m)),
                None => {}
            },
            Btn::Balls => self.open_balls(),
            Btn::Rec => self.out.push(StageOut::Record),
            Btn::Zero => self.zero_sel(w),
            Btn::Copy => {
                if self.copy_parts(w) {
                    self.buzz(8);
                    let n = self.group.len().max(1);
                    self.say(format!("copy parts: {n}"), false);
                }
            }
            Btn::Paste => {
                // a finger has no hover: paste lands in the middle of the open stage
                let h = self.hover;
                self.hover = Some((self.cw / 2.0, (self.safe_top + self.shelf_top()) / 2.0));
                self.paste_parts(w);
                self.hover = h;
                self.buzz(8);
            }
            Btn::Delete => self.remove_sel(w),
            Btn::Midi => self.out.push(StageOut::ConnectMidi),
            Btn::Undo => self.undo(w),
            Btn::Redo => self.redo(w),
            Btn::Start => self.to_start(w),
            Btn::Fit => {
                self.room = false;
                self.framed = None;
                self.readout = None;
                self.fly_fit(w);
                self.buzz(6);
            }
            Btn::Room => {
                self.room = !self.room;
                if self.room {
                    self.select(None);
                    self.room = true;
                }
                self.buzz(6);
            }
        }
    }

    // ---------- drawing the chrome ----------
    pub(super) fn draw_chrome(&mut self, p: &egui::Painter, w: &World) {
        if let Some(g) = self.carry_ghost {
            // an arm with nothing to ride yet
            let z = w.s.zoom;
            let o = self.scr(g);
            let pen = Pen::new(p, z, o.x as f64, o.y as f64, w.clock.view);
            let ghost = Pen { ..pen };
            draw_arm(&ghost, -24.0, 0.0, 0.0, 0.0, 24.0, 0.0, f64::NEG_INFINITY);
        }
        self.draw_bezel(p, w);
        self.draw_shelf(p);
        self.draw_glyph(p, w);
        self.draw_buttons(p, w);
        self.draw_bin(p);
    }
    fn draw_shelf(&mut self, p: &egui::Painter) {
        let top = self.shelf_top();
        let r = Rect::from_min_max(self.scr((0.0, top)), self.scr((self.cw, self.ch)));
        p.rect_filled(r, 0.0, pal().bg);
        let sw = self.slot_w();
        let ppp = p.ctx().pixels_per_point();
        self.shelf_cache.ensure(p.ctx(), super::theme::theme_index(), ppp);
        let clip = p.with_clip_rect(Rect::from_min_max(self.scr((0.0, top + 1.0)), self.scr((self.cw, top + SHELF_H as f64))));
        for (i, kind) in PARTS.iter().enumerate() {
            let x = sw * (i as f64 + 0.5) - self.shelf_x;
            if x < -sw || x > self.cw + sw {
                continue;
            }
            let o = self.scr((x, top + SHELF_H as f64 / 2.0));
            let mut m = self.shelf_cache.icons[i].clone();
            m.translate(vec2(o.x, o.y));
            clip.add(egui::Shape::mesh(m));
            if self.armed == Some(*kind) {
                let rr = Rect::from_min_max(self.scr((sw * i as f64 - self.shelf_x + 2.0, top + 2.0)), self.scr((sw * (i + 1) as f64 - self.shelf_x - 2.0, top + SHELF_H as f64 - 2.0)));
                p.rect_stroke(rr, 0.0, Stroke::new(1.0, pal().hot), egui::StrokeKind::Inside);
            }
        }
        if self.scrap && !self.bin_hot {
            // the tray dims, and pulses red: letting go here deletes
            p.rect_filled(r, 0.0, alpha(pal().bg, 0.65));
            let a = 0.2 + 0.08 * (self.now * 1000.0 / 90.0).sin();
            p.rect_filled(r, 0.0, alpha(pal().bad, a as f32));
        }
        p.line_segment([self.scr((0.0, top)), self.scr((self.cw, top))], Stroke::new(1.0, pal().faint));
        // more parts past either edge: the tray fades out there
        for (on, x0, x1) in [(self.shelf_x > 1.0, 0.0, 28.0), (self.shelf_x < self.shelf_max() - 1.0, self.cw, self.cw - 28.0)] {
            if !on {
                continue;
            }
            let mut m = egui::epaint::Mesh::default();
            let (a, b) = (self.scr((x0, top + 1.0)), self.scr((x1, top + SHELF_H as f64)));
            m.colored_vertex(pos2(a.x, a.y), pal().bg);
            m.colored_vertex(pos2(b.x, a.y), Color32::TRANSPARENT);
            m.colored_vertex(pos2(b.x, b.y), Color32::TRANSPARENT);
            m.colored_vertex(pos2(a.x, b.y), pal().bg);
            m.add_triangle(0, 1, 2);
            m.add_triangle(0, 2, 3);
            p.add(egui::Shape::mesh(m));
        }
    }
    fn draw_glyph(&self, p: &egui::Painter, w: &World) {
        let (x, y) = self.glyph_at();
        let c = self.scr((x, y));
        let bpm = if w.s.bpm != 0.0 { w.s.bpm } else { w.cogs.iter().map(|c| w.motor_rpm(c)).find(|r| *r != 0.0).unwrap_or(0.0).abs() };
        let a = (w.clock.view * std::f64::consts::PI * bpm / 60.0) as f32;
        let k = if w.clock.paused { 0.45 } else { 1.0 };
        p.circle_stroke(c, 13.0, Stroke::new(1.0, alpha(pal().dim, k)));
        let d = vec2(a.cos(), a.sin()) * 13.0;
        p.line_segment([c - d, c + d], Stroke::new(1.0, alpha(pal().fg, k)));
        p.circle_filled(c - d, 2.0, alpha(pal().fg, k));
        p.circle_filled(c + d, 2.0, alpha(pal().fg, k));
    }
    fn draw_buttons(&mut self, p: &egui::Painter, w: &World) {
        for (b, r) in self.buttons(w) {
            let r = r.translate(self.rect.min.to_vec2());
            let icon = |me: &mut Stage, name: &str, flip: bool, tint: Color32| {
                let ir = Rect::from_center_size(r.center(), vec2(22.0, 22.0));
                me.icons.paint(p, name, flip, ir, tint);
            };
            match b {
                Btn::Edit => icon(self, if self.editor_mode(w) == Some("notes") { "Piano" } else { "MixerVertical" }, false, pal().fg),
                Btn::Balls => icon(self, "Piano", false, pal().fg),
                Btn::Rec => {
                    if self.io.recording {
                        p.rect_filled(r, 8.0, pal().pad);
                    }
                    icon(self, "Record", false, pal().hot)
                }
                Btn::Zero => icon(self, "Zero", false, pal().fg),
                Btn::Copy => icon(self, "Copy", false, pal().fg),
                Btn::Paste => icon(self, "Clipboard", false, pal().fg),
                Btn::Delete => icon(self, "Trash", false, pal().fg),
                Btn::Undo => icon(self, "Reset", false, alpha(pal().fg, if self.edits.can_undo() { 1.0 } else { 0.3 })),
                Btn::Redo => icon(self, "Reset", true, alpha(pal().fg, if self.edits.can_redo() { 1.0 } else { 0.3 })),
                Btn::Start => icon(self, "TrackPrevious", false, if w.clock.at_start { pal().hot } else { pal().fg }),
                Btn::Fit => {
                    let lost = self.machine_lost(w);
                    icon(self, "EnterFullScreen", false, if lost { pal().hot } else { pal().fg })
                }
                Btn::Room => icon(self, "MixerHorizontal", false, if self.room { pal().hot } else { pal().fg }),
                Btn::Midi => {
                    let on = self.io.midi_connected;
                    let (bg, ink) = if on { (pal().sel, pal().bg) } else { (pal().pad, pal().sel) };
                    p.rect_filled(r, 8.0, bg);
                    // the Bluetooth rune, stroked
                    let o = r.left_center() + vec2(10.0, -8.0);
                    let k = 16.0 / 15.0;
                    let pts = [(4.5, 4.5), (10.5, 10.0), (7.5, 12.5), (7.5, 2.5), (10.5, 5.0), (4.5, 10.5)];
                    let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| o + vec2(x * k, y * k)).collect();
                    p.add(egui::Shape::line(pts, Stroke::new(1.2, ink)));
                    p.text(r.left_center() + vec2(32.0, 0.0), Align2::LEFT_CENTER, self.io.midi_label.unwrap_or("MIDI"), FontId::monospace(13.0), ink);
                }
            }
        }
    }
    pub(super) fn draw_readout(&mut self, p: &egui::Painter) {
        let Some((text, until)) = &self.readout else { return };
        if self.now > *until {
            self.readout = None;
            return;
        }
        let top = self.ch - INTERACTION_H as f64 - self.safe_bot;
        let r = Rect::from_min_max(self.scr((0.0, top)), self.scr((self.cw, self.ch)));
        p.rect_filled(r, 0.0, pal().bg);
        p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, pal().line));
        p.text(self.scr((self.cw / 2.0, top + INTERACTION_H as f64 / 2.0)), Align2::CENTER_CENTER, text, FontId::monospace(14.0), pal().hot);
    }

    // ---------- the readout ----------
    fn cog_word(c: &cogs_sim::Cog) -> &'static str {
        if c.is_deck() { "deck" } else if c.track.is_some() { "disc" } else if c.motor.is_some() { "motor" } else { "cog" }
    }
    fn block_text(w: &World, blocked: Option<Option<u32>>) -> Option<String> {
        let by = blocked?;
        Some(match by.and_then(|id| w.cog(id)) {
            Some(b) => format!("blocked by {} {}", Self::cog_word(b), b.id),
            None => "blocked by overlap".into(),
        })
    }
    /// With ratio snap or the global lock on: the cog's size on the universal ladder ("1/4", "1/8T", "1 bar": its
    /// share of the bar-sized cog), its teeth, its speed ratio to the cog it hangs from (when meshed and unjammed),
    /// and what a turn lasts on the tempo lock. `other` is the cog it hangs from, or itself when none.
    pub(super) fn grid_line(&self, w: &World, id: u32, anchor: Option<u32>, blocked: Option<Option<u32>>) -> Option<RatioLine> {
        let ci = w.cog_ix(id)?;
        if !w.snap_holds(ci) {
            return None;
        }
        let c = &w.cogs[ci];
        let v = cogs_sim::note_text(w.size_bars(ci));
        let on = w.on_grid(c.n);
        let mark = if on { "● " } else { "" };
        let rel = anchor.and_then(|aid| w.cog_ix(aid)).and_then(|ai| {
            let a = &w.cogs[ai];
            if ci == ai || c.jam || a.jam {
                return None;
            }
            if w.contact(ci, ai) == Some(cogs_sim::Contact::Mesh) {
                let x = match (c.k, a.k) {
                    (Some(ck), Some(ak)) if ak != 0.0 => (ck / ak).abs(),
                    _ => a.n / c.n,
                };
                let f = frac_text(x);
                let name = format!("{} {}", Self::cog_word(a), a.id);
                let label = if (x - 1.0).abs() < 1e-9 { format!("1× {name}") } else if x > 1.0 { format!("{f}× {name}") } else { format!("{f} {name}") };
                return Some(label);
            }
            None
        });
        let now = if w.turn_timed(ci) { format!(" · turns in {}", cogs_sim::note_text(w.turn_bars(ci))) } else { String::new() };
        let rel_part = rel.as_ref().map(|r| format!(" · {r}")).unwrap_or_default();
        let why = Self::block_text(w, blocked);
        let blk_part = why.as_ref().map(|s| format!(" · {s}")).unwrap_or_default();
        let text = format!("{mark}{v} · {} teeth{rel_part}{now}{blk_part}", c.n);
        let small = if let Some(s) = why {
            s
        } else if let Some(r) = rel {
            format!("{}t · {r}", c.n)
        } else if w.turn_timed(ci) {
            format!("{} teeth · turn {}", c.n, cogs_sim::note_text(w.turn_bars(ci)))
        } else {
            format!("{} teeth", c.n)
        };
        let other = anchor.filter(|a| *a != id && w.cog(*a).is_some()).unwrap_or(id);
        Some(RatioLine { text, big: v, small, snapped: on && blocked.is_none(), other })
    }
    pub(super) fn resize_text(&self, w: &World, id: u32, anchor: Option<u32>, blocked: Option<Option<u32>>) -> String {
        match self.grid_line(w, id, anchor, blocked) {
            Some(l) => l.text,
            None => {
                let c = w.cog(id);
                let n = c.map(|c| c.n).unwrap_or(0.0);
                let free = c.map_or(false, |c| c.free) && w.snap_on();
                let why = Self::block_text(w, blocked).map(|s| format!(" · {s}")).unwrap_or_default();
                format!("teeth: {n}{}{why}", if free { " (free)" } else { "" })
            }
        }
    }
    /// While a resize with ratio snap is reporting: on the stage, a line between the two cogs, the other one ringed,
    /// and the ladder value in a large tag.
    pub(super) fn draw_ratio(&self, p: &egui::Painter, w: &World) {
        use super::gesture::Grip;
        let from_gesture = self.gesture.as_ref().filter(|a| a.hinted).and_then(|a| match &a.g {
            Gesture::Rim { id, grow: Some(g), blocked } => Some((*id, g.anchor.map(|i| w.cogs[i].id), *blocked)),
            _ => None,
        });
        let from_grip = self.grip.as_ref().filter(|g| g.hinted).and_then(|g| match &g.hand {
            Grip::Cog { id, anchor, blocked, .. } => Some((*id, *anchor, *blocked)),
            _ => None,
        });
        let Some((id, anchor, blocked)) = from_gesture.or(from_grip) else { return };
        let Some(l) = self.grid_line(w, id, anchor, blocked) else { return };
        let (Some(c), Some(a)) = (w.cog(id), w.cog(l.other)) else { return };
        let ink = if blocked.is_some() { pal().bad } else if l.snapped { pal().hot } else { pal().fg };
        if l.other != id {
            let (sc, sa) = (self.to_screen(w, c.x, c.y), self.to_screen(w, a.x, a.y));
            p.extend(egui::Shape::dashed_line(&[self.scr(sc), self.scr(sa)], Stroke::new(1.5, alpha(ink, 0.8)), 5.0, 4.0));
            p.circle_stroke(self.scr(sa), (a.radius() * w.s.zoom + 5.0) as f32, Stroke::new(1.5, alpha(ink, 0.8)));
        }
        // at the top of the stage, where fingers on a cog don't cover it and it stands still as the cogs move
        let (t, _) = self.free_area();
        let (hw, hh) = (96.0, 27.0);
        let (x, y) = (self.cw / 2.0, t + hh + 10.0);
        let r = Rect::from_center_size(self.scr((x, y)), vec2(2.0 * hw as f32, 2.0 * hh as f32));
        p.rect_filled(r, 10.0, alpha(pal().bg, 0.95));
        p.rect_stroke(r, 10.0, Stroke::new(if l.snapped || blocked.is_some() { 2.0 } else { 1.0 }, ink), egui::StrokeKind::Inside);
        p.text(r.center() - vec2(0.0, 9.0), Align2::CENTER_CENTER, &l.big, FontId::proportional(21.0), ink);
        p.text(r.center() + vec2(0.0, 13.0), Align2::CENTER_CENTER, &l.small, FontId::proportional(11.0), if blocked.is_some() { pal().bad } else { pal().fg });
    }
    pub(super) fn readout_of(&self, w: &World, g: &Gesture) -> Option<String> {
        let kind_label = |k: cogs_sim::VoiceKind| match k {
            cogs_sim::VoiceKind::Synth => "modal".to_string(),
            cogs_sim::VoiceKind::Wave => "synth".to_string(),
            k => k.name().to_string(),
        };
        let on_off = |b: bool| if b { "on" } else { "off" };
        Some(match g {
            Gesture::Carry { kind, .. } => format!("place part: {kind}"),
            Gesture::Shelf { mode, kind, .. } => {
                if *mode == 2 {
                    let i = PARTS.iter().position(|k| *k == self.slot_at(self.cw / 2.0)).unwrap_or(0);
                    format!("parts: {} of {}", i + 1, PARTS.len())
                } else {
                    format!("place part: {kind}")
                }
            }
            Gesture::Arm { id, .. } | Gesture::ArmBody(id) => {
                let a = w.arms.iter().find(|a| a.id == *id)?;
                format!("arm length: {} px · angle: {}°", a.len.round(), (cogs_sim::wrap(a.a) * 180.0 / std::f64::consts::PI).round())
            }
            Gesture::Pad { id, rim, .. } => {
                let o = w.pads.iter().find(|a| a.id == *id)?;
                if *rim {
                    format!("pad radius: {} px", fmt3(o.r))
                } else {
                    let v = &o.voice;
                    let note = if matches!(v.kind, cogs_sim::VoiceKind::Synth | cogs_sim::VoiceKind::Wave) {
                        format!(" · {}", note_name(v.midi(v.note) as i64))
                    } else {
                        String::new()
                    };
                    format!("pad voice: {}{note}", kind_label(v.kind))
                }
            }
            Gesture::Span { reader, id, end, .. } => {
                if *reader {
                    let r = w.readers.iter().find(|a| a.id == *id)?;
                    let len = (r.x2 - r.x1).hypot(r.y2 - r.y1).round();
                    let what = if r.tines != 0.0 { "comb" } else { "reader" };
                    if *end != 0 { format!("{what} length: {len} px") } else { format!("{what} voice: {}", kind_label(r.voice.kind)) }
                } else {
                    let s = w.strings.iter().find(|a| a.id == *id)?;
                    format!("{} note: {} · {} px", s.kind, note_name(s.midi().round() as i64), s.len().round())
                }
            }
            Gesture::Belt(id) => format!("belt crossed: {}", on_off(w.belts.iter().find(|b| b.id == *id)?.cross)),
            Gesture::Stylus { id, k, .. } => {
                let a = *w.cog(*id)?.deck()?.styluses.get(*k)?;
                format!("stylus {}: {:.0}°", k + 1, cogs_sim::wrap(a) * 180.0 / std::f64::consts::PI)
            }
            Gesture::Cog { id, .. } => {
                let c = w.cog(*id)?;
                format!("{} position: {}, {}", if c.track.is_some() { "disc" } else if c.motor.is_some() { "motor" } else { "cog" }, c.x.round(), c.y.round())
            }
            Gesture::Rim { id, grow, blocked } => {
                let ci = w.cog_ix(*id)?;
                let anchor = grow.as_ref().map_or_else(|| w.resizer(ci).anchor, |g| g.anchor).map(|a| w.cogs[a].id);
                self.resize_text(w, *id, anchor, *blocked)
            }
            Gesture::Knob { id, mode, .. } => {
                let ci = w.cog_ix(*id)?;
                match mode {
                    0 => format!("phase: {:.1}°", cogs_sim::wrap(w.render_th(ci)) * 180.0 / std::f64::consts::PI),
                    1 => format!("speed rpm: {:.1}", w.rpm(ci)),
                    _ => format!("scrub rpm: {:.1}", self.spin_of(*id).map(|s| s.rpm).unwrap_or(0.0)),
                }
            }
            Gesture::Notes { id, .. } => {
                let ci = w.cog_ix(*id)?;
                let at = self.gesture.as_ref().map(|a| a.last).unwrap_or((0.0, 0.0));
                let q = self.to_world(w, at);
                let t = w.cogs[ci].track.as_ref()?;
                match w.cell_at(ci, q.0, q.1) {
                    Some((ring, _)) => format!("disc note: {}", note_name(t.ring_note(ring as i64) as i64)),
                    None => format!("disc notes: {} pins", t.dots.len()),
                }
            }
            Gesture::Pan { boxing, .. } => {
                if *boxing {
                    format!("select parts: {}", self.group.len())
                } else {
                    format!("view: {}% · {}, {}", (w.s.zoom * 100.0).round(), w.view.x.round(), w.view.y.round())
                }
            }
            Gesture::Group { .. } => format!("move parts: {}", self.group.len()),
            Gesture::Marquee { .. } => format!("select parts: {}", self.group.len()),
            Gesture::Cam(id) => {
                let m = w.cams.iter().find(|m| m.id == *id)?;
                format!("cam {} lift: {}%", m.id, (w.cam_lift(m) * 100.0).round())
            }
            Gesture::Probe(id) => {
                let pr = w.probes.iter().find(|m| m.id == *id)?;
                let host = match pr.host {
                    Some(cogs_sim::Host::Ball) => format!("ball {} in sphere {}", pr.ball, pr.on),
                    Some(h) => format!("{} {}", h.name(), pr.on),
                    None => "nothing".into(),
                };
                format!("probe {} on {host}: {}%", pr.id, (w.probe_now(pr) * 100.0).round())
            }
            Gesture::Lfo { id, rim, .. } => {
                let l = w.lfos.iter().find(|m| m.id == *id)?;
                if *rim { format!("lfo {} radius {}", l.id, l.r.round()) } else {
                    let rate = if l.sync == "free" { format!("{} Hz", super::draw::fmt_rate(l.rate)) } else { l.sync.clone() };
                    format!("lfo {}: {} · {rate} · {}%", l.id, l.shape, (w.lfo_value(l) * 100.0).round())
                }
            }
            Gesture::Field { id, edge, .. } => {
                let f = w.fields.iter().find(|m| m.id == *id)?;
                if *edge { format!("fx {} radius {}", f.id, f.r.round()) } else { format!("fx {}: {}", f.id, if f.mode == "dist" { "distortion" } else { &f.mode }) }
            }
            Gesture::PitIn { id, ball, .. } => {
                let p = w.pits.iter().find(|p| p.id == *id)?;
                match ball.and_then(|b| p.balls.iter().find(|x| x.id == b)) {
                    Some(b) => format!("ball {}", note_name(b.note as i64)),
                    None => format!("{} ball{}", p.balls.len(), if p.balls.len() == 1 { "" } else { "s" }),
                }
            }
            _ => return None,
        })
    }
    pub(super) fn grip_readout(&self, w: &World, g: &super::gesture::Grip) -> String {
        use super::gesture::Grip;
        match g {
            Grip::Cog { id, anchor, blocked, .. } => self.resize_text(w, *id, *anchor, *blocked),
            Grip::Field { id, .. } => format!("fx {id} radius {}", w.fields.iter().find(|f| f.id == *id).map(|f| f.r.round()).unwrap_or(0.0)),
            Grip::Pad { id, .. } => format!("pad radius: {} px", fmt3(w.pads.iter().find(|f| f.id == *id).map(|f| f.r).unwrap_or(0.0))),
            Grip::Lfo { id, .. } => format!("lfo {id} radius {}", w.lfos.iter().find(|f| f.id == *id).map(|f| f.r.round()).unwrap_or(0.0)),
            Grip::Pit { id, .. } => format!("sphere: {} across", w.pits.iter().find(|p| p.id == *id).map(|p| p.w.round()).unwrap_or(0.0)),
            Grip::Arm { id, .. } => format!("arm length: {}", w.arms.iter().find(|f| f.id == *id).map(|f| f.len.round()).unwrap_or(0.0)),
            Grip::SpanSeated { id, .. } | Grip::SpanFree { reader: true, id, .. } => {
                format!("reader length: {}", w.readers.iter().find(|f| f.id == *id).map(|r| (r.x2 - r.x1).hypot(r.y2 - r.y1).round()).unwrap_or(0.0))
            }
            Grip::SpanFree { id, .. } => format!("string length: {}", w.strings.iter().find(|f| f.id == *id).map(|r| r.len().round()).unwrap_or(0.0)),
        }
    }

    // ---------- copy and paste ----------
    /// copyParts: a copied cog takes its arms and cams; a belt comes when both its cogs do.
    pub(super) fn copy_parts(&mut self, w: &World) -> bool {
        let items: Vec<Sel> = if !self.group.is_empty() { self.group.clone() } else { self.sel.into_iter().filter(|s| !matches!(s, Sel::Dot { .. })).collect() };
        if items.is_empty() {
            return false;
        }
        let ids: Vec<u64> = items.iter().filter_map(|s| s.part()).map(|p| sel_id(sel_of(p)) as u64).collect();
        let j = w.serialize();
        let has = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_u64()).map_or(false, |i| ids.contains(&i));
        let list = |k: &str, f: &dyn Fn(&Value) -> bool| Value::Array(j[k].as_array().map(|a| a.iter().filter(|v| f(v)).cloned().collect()).unwrap_or_default());
        self.clip = Some(json!({
            "cogs": list("cogs", &|v| has(v, "id")), "arms": list("arms", &|v| has(v, "id") || has(v, "cog")), "pads": list("pads", &|v| has(v, "id")),
            "readers": list("readers", &|v| has(v, "id")), "strings": list("strings", &|v| has(v, "id")),
            "belts": list("belts", &|v| has(v, "a") && has(v, "b")), "cams": list("cams", &|v| has(v, "id") || has(v, "cog")),
            "pits": list("pits", &|v| has(v, "id")), "fields": list("fields", &|v| has(v, "id")), "lfos": list("lfos", &|v| has(v, "id")),
        }));
        true
    }
    /// pasteParts: lands centred under the pointer (or a step down-right), slid clear of other cogs, selected.
    pub(super) fn paste_parts(&mut self, w: &mut World) -> bool {
        let Some(mut c) = self.clip.clone() else { return false };
        let mut j = w.serialize();
        let mut map: Vec<(u64, u64)> = Vec::new();
        let next = w.next as u64;
        let fresh = |old: u64, map: &mut Vec<(u64, u64)>| {
            let n = next + map.len() as u64;
            map.push((old, n));
            n
        };
        let get = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let mut pts = Vec::new();
        if c.get("lfos").is_none() { c["lfos"] = json!([]) }
        if j.get("lfos").is_none() { j["lfos"] = json!([]) }
        for k in ["cogs", "pads", "pits", "fields", "lfos"] {
            for o in c[k].as_array().unwrap() {
                pts.push((get(o, "x"), get(o, "y")));
            }
        }
        for k in ["readers", "strings"] {
            for o in c[k].as_array().unwrap() {
                pts.push(((get(o, "x1") + get(o, "x2")) / 2.0, (get(o, "y1") + get(o, "y2")) / 2.0));
            }
        }
        let step = 30.0 / w.s.zoom;
        let (mut dx, mut dy) = (step, step);
        if let (false, Some(h)) = (pts.is_empty(), self.hover) {
            let at = self.to_world(w, h);
            let (x0, x1) = pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.0), a.1.max(p.0)));
            let (y0, y1) = pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.1), a.1.max(p.1)));
            dx = at.0 - (x0 + x1) / 2.0;
            dy = at.1 - (y0 + y1) / 2.0;
        }
        let bump = |o: &mut Value, k: &str, d: f64| {
            let v = o[k].as_f64().unwrap_or(0.0) + d;
            o[k] = json!(v);
        };
        // an LFO pasted keeps its links to the parts it turned
        for k in ["cogs", "pads", "fields", "pits", "lfos"] {
            for o in c[k].as_array_mut().unwrap() {
                let id = fresh(o["id"].as_u64().unwrap_or(0), &mut map);
                o["id"] = json!(id);
                bump(o, "x", dx);
                bump(o, "y", dy);
                if k == "pits" {
                    for b in o["balls"].as_array_mut().into_iter().flatten() {
                        bump(b, "bx", dx);
                        bump(b, "by", dy);
                    }
                }
            }
        }
        for k in ["readers", "strings"] {
            for o in c[k].as_array_mut().unwrap() {
                let id = fresh(o["id"].as_u64().unwrap_or(0), &mut map);
                o["id"] = json!(id);
                for (a, d) in [("x1", dx), ("y1", dy), ("x2", dx), ("y2", dy)] {
                    bump(o, a, d);
                }
            }
        }
        let look = |map: &Vec<(u64, u64)>, id: Option<u64>| id.and_then(|i| map.iter().find(|m| m.0 == i).map(|m| m.1));
        for o in c["readers"].as_array_mut().unwrap() {
            o["on"] = json!(look(&map, o["on"].as_u64()));
        }
        let live: Vec<u64> = w.cogs.iter().map(|c| c.id as u64).collect();
        for k in ["arms", "cams"] {
            let arr = c[k].as_array_mut().unwrap();
            arr.retain(|a| a["cog"].as_u64().map_or(false, |i| look(&map, Some(i)).is_some() || live.contains(&i)));
            for a in arr.iter_mut() {
                match look(&map, a["cog"].as_u64()) {
                    Some(n) => a["cog"] = json!(n),
                    None => bump(a, if k == "arms" { "a" } else { "ang" }, 0.4),
                }
                if k == "cams" {
                    if let Some(n) = look(&map, a["to"].as_u64()) {
                        a["to"] = json!(n);
                    }
                }
            }
        }
        for k in ["arms", "cams"] {
            for a in c[k].as_array_mut().unwrap() {
                let id = fresh(a["id"].as_u64().unwrap_or(0), &mut map);
                a["id"] = json!(id);
            }
        }
        for b in c["belts"].as_array_mut().unwrap() {
            b["a"] = json!(look(&map, b["a"].as_u64()));
            b["b"] = json!(look(&map, b["b"].as_u64()));
            let id = fresh(b["id"].as_u64().unwrap_or(0), &mut map);
            b["id"] = json!(id);
        }
        for (k, v) in c.as_object().unwrap() {
            if let (Some(dst), Some(src)) = (j[k.as_str()].as_array_mut(), v.as_array()) {
                dst.extend(src.iter().cloned());
            }
        }
        if w.reload(&j).is_err() {
            return false;
        }
        let made: Vec<u32> = map.iter().map(|m| m.1 as u32).collect();
        let pasted = box_select(w, (-1e12, -1e12), (1e12, 1e12)).into_iter().filter(|s| made.contains(&sel_id(*s))).collect::<Vec<_>>();
        let mut pasted = pasted;
        for (i, a) in w.arms.iter().enumerate() {
            let _ = i;
            if made.contains(&a.id) && !pasted.contains(&Sel::Arm(a.id)) {
                pasted.push(Sel::Arm(a.id));
            }
        }
        // a paste that would land on cogs slides to the nearest clear spot, everything it brought with it
        let pc: Vec<(usize, f64, f64)> = pasted.iter().filter_map(|s| if let Sel::Cog(i) = s { w.cog_ix(*i).map(|ci| (ci, w.cogs[ci].x, w.cogs[ci].y)) } else { None }).collect();
        // one landing square on a part already there (on its axle) would be grabbed with it: a step aside first,
        // then clear of it
        let mine: Vec<usize> = pc.iter().map(|m| m.0).collect();
        let tol = w.s.coax_tol;
        let on_axle = pc.iter().any(|&(_, x, y)| w.cogs.iter().enumerate().any(|(o, c)| !mine.contains(&o) && (c.x - x).hypot(c.y - y) <= tol));
        let (ex, ey) = if on_axle { w.clear_shift(&pc, step, step, None) } else { w.clear_shift(&pc, 0.0, 0.0, None) };
        if ex != 0.0 || ey != 0.0 {
            for s in &pasted {
                match *s {
                    Sel::Pad(i) => {
                        if let Some(o) = w.pads.iter_mut().find(|o| o.id == i) {
                            o.x += ex;
                            o.y += ey;
                        }
                    }
                    Sel::Field(i) => {
                        if let Some(o) = w.fields.iter_mut().find(|o| o.id == i) {
                            o.x += ex;
                            o.y += ey;
                        }
                    }
                    Sel::Lfo(i) => {
                        if let Some(o) = w.lfos.iter_mut().find(|o| o.id == i) {
                            o.x += ex;
                            o.y += ey;
                        }
                    }
                    Sel::Pit(i) => {
                        if let Some(o) = w.pits.iter_mut().find(|o| o.id == i) {
                            o.shift(ex, ey);
                        }
                    }
                    Sel::Reader(i) => {
                        if let Some(o) = w.readers.iter_mut().find(|o| o.id == i && o.on.is_none()) {
                            o.x1 += ex;
                            o.y1 += ey;
                            o.x2 += ex;
                            o.y2 += ey;
                        }
                    }
                    Sel::String(i) => {
                        if let Some(o) = w.strings.iter_mut().find(|o| o.id == i) {
                            o.x1 += ex;
                            o.y1 += ey;
                            o.x2 += ex;
                            o.y2 += ey;
                        }
                    }
                    _ => {}
                }
            }
            w.solve();
        }
        if pasted.len() == 1 {
            self.select(Some(pasted[0]));
        } else {
            self.sel = None;
            self.group = pasted;
        }
        self.changed(w, true);
        let _ = PartRef::Cog(0);
        true
    }
}

pub(super) fn sel_id(s: Sel) -> u32 {
    match s {
        Sel::Cog(i) | Sel::Arm(i) | Sel::Pad(i) | Sel::Reader(i) | Sel::String(i) | Sel::Belt(i) | Sel::Cam(i) | Sel::Pit(i) | Sel::Probe(i) | Sel::Field(i) | Sel::Lfo(i) => i,
        Sel::Dot { cog, .. } => cog,
    }
}
fn fmt3(x: f64) -> String {
    let s = format!("{:.3}", x);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
