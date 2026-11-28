//! The panel, the app's global menu (stage.js buildPanel), in the synth editor's manner: rounded cards on the sheet,
//! each with a small caption, controls a thumb can hit. From the top: play, undo, redo and close; the look (theme
//! swatches); the shipped worlds; the keyboard and the sound; the selection's rows; the room; the master's line amp;
//! files; starting over; the advanced drawer.

use super::bezel::{Key, VERB_COLORS, VERB_MODES};
use super::sheet::{choice_row, cogs_file, cogs_file_name, key_row, legend, num_row, switch, toggle_row, GRAB_H};
use super::theme::{theme_index, Theme, THEMES};
use super::*;
use egui::{vec2, Align2, FontId, Response, RichText, Sense, Stroke, Ui};

/// What the app tells the panel about itself each frame (`Stage::app`).
#[derive(Clone, Debug, Default)]
pub struct AppInfo {
    /// One line about the sound and the keyboards.
    pub status: String,
    /// A keyboard is connected.
    pub connected: bool,
    /// The shipped world (crate::WORLDS) loaded last, if the machine is one.
    pub world: Option<usize>,
    /// The sound's readouts, label and value: rate, buffer, latency...
    pub audio: Vec<(&'static str, String)>,
}

/// The cards' outer gap and inner margin.
const GAP: f32 = 10.0;
const PAD_IN: i8 = 12;
/// A row's height for a thumb.
const ROW_H: f32 = 44.0;
/// The label column of the cards' grids.
pub(super) const LABEL_W: f32 = 92.0;
/// The value column right of every slider.
const VALUE_W: f32 = 64.0;

/// A rounded card holding one group, its caption small and quiet (the synth editor's `card`). Inside, buttons sit on
/// the card's line colour so they read against it.
pub(super) fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = egui::Frame::new().fill(pal().pad).corner_radius(14).inner_margin(egui::Margin::same(PAD_IN)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        on_card(ui);
        if !title.is_empty() {
            ui.label(RichText::new(title.to_uppercase()).size(11.0).color(pal().caption));
            ui.add_space(2.0);
        }
        add(ui)
    });
    ui.add_space(GAP);
    r.inner
}
/// Widgets on a card: a step up from it.
fn on_card(ui: &mut Ui) {
    let v = ui.visuals_mut();
    let t = pal();
    v.widgets.inactive.weak_bg_fill = t.line;
    v.widgets.inactive.bg_fill = t.line;
    v.widgets.hovered.weak_bg_fill = t.raise;
    v.widgets.hovered.bg_fill = t.raise;
    v.widgets.active.weak_bg_fill = t.raise2;
    v.widgets.active.bg_fill = t.raise2;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = egui::CornerRadius::same(10);
        w.bg_stroke = Stroke::NONE;
    }
    v.selection.bg_fill = t.accent;
    v.selection.stroke = Stroke::new(1.0, t.ink);
    let s = ui.spacing_mut();
    s.item_spacing = vec2(8.0, 8.0);
    s.button_padding = vec2(14.0, 8.0);
    s.interact_size.y = 36.0;
}
/// A wide button of one colour, its words centred: `fill` None is the card's own button colour.
fn pill(ui: &mut Ui, text: &str, size: egui::Vec2, fill: Option<Color32>, ink: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let t = pal();
    let base = fill.unwrap_or(t.line);
    let col = if r.is_pointer_button_down_on() { if fill.is_some() { base.gamma_multiply(0.8) } else { t.raise2 } } else { base };
    let p = ui.painter();
    p.rect_filled(rect, size.y.min(44.0) / 2.0, col);
    p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(14.5), ink);
    r
}
/// A pill that reads as a choice, lit when chosen.
fn choice(ui: &mut Ui, text: &str, on: bool) -> Response {
    let t = pal();
    let font = FontId::proportional(14.0);
    let tw = ui.painter().layout_no_wrap(text.to_string(), font, t.fg).size().x;
    pill(ui, text, vec2(tw + 32.0, 40.0), on.then_some(t.accent), if on { t.ink } else { t.fg })
}

/// A theme as a tile: a corner of its stage (a disc with its stylus lit, a reader, a selected part, its glow behind)
/// over its name, and its part colours as dots.
fn swatch(ui: &Ui, r: egui::Rect, t: &Theme, on: bool) {
    let p = ui.painter();
    let round = 12.0;
    p.rect_filled(r, round, t.bg);
    let name_h = 24.0;
    let view = egui::Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - name_h));
    let g = |c: [f32; 3]| Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8);
    let rad = (view.height() * 0.3).min(view.width() * 0.2);
    let c = pos2(view.left() + view.width() * 0.34, view.center().y + 2.0);
    // the glow behind the disc: its low and mid
    for k in 0..10 {
        let f = 1.0 - k as f32 / 10.0;
        p.circle_filled(c + vec2(-rad * 0.3, 0.0), rad * (1.0 + 0.9 * f), g(t.glow[0]).gamma_multiply(0.016));
        p.circle_filled(c + vec2(rad * 0.4, rad * 0.25), rad * (0.7 + 0.7 * f), g(t.glow[1]).gamma_multiply(0.014));
    }
    p.circle_filled(c, rad, t.bg.gamma_multiply(0.6));
    p.circle_stroke(c, rad, Stroke::new(1.2, t.dim));
    p.circle_stroke(c, rad * 0.55, Stroke::new(1.0, t.line));
    for (k, a) in [0.6f32, 2.2, 3.5, 4.6].iter().enumerate() {
        p.circle_filled(c + vec2(a.cos(), a.sin()) * rad * (0.4 + 0.12 * k as f32), 1.6, t.fg);
    }
    // the stylus, lit, and its reader out to the right
    let a = -0.8f32;
    p.line_segment([c, c + vec2(a.cos(), a.sin()) * rad * 0.95], Stroke::new(1.6, t.hot));
    p.circle_filled(c + vec2(a.cos(), a.sin()) * rad * 0.95, 2.4, t.hot);
    let rx = view.right() - view.width() * 0.2;
    p.line_segment([c + vec2(rad, 0.0), pos2(rx, c.y)], Stroke::new(1.4, t.read));
    // a selected part: its ring in the selection colour
    p.circle_filled(pos2(rx, c.y), rad * 0.42, t.pad);
    p.circle_stroke(pos2(rx, c.y), rad * 0.42, Stroke::new(1.0, t.fg));
    p.circle_stroke(pos2(rx, c.y), rad * 0.42 + 3.0, Stroke::new(1.4, t.sel));
    // the name, on its pad strip
    let strip = egui::Rect::from_min_max(pos2(r.min.x, r.max.y - name_h), r.max);
    p.rect_filled(strip, egui::CornerRadius { nw: 0, ne: 0, sw: round as u8, se: round as u8 }, t.pad);
    p.text(pos2(strip.left() + 9.0, strip.center().y), Align2::LEFT_CENTER, t.name, FontId::proportional(12.0), if on { t.bright } else { t.fg });
    // its signature accent as a little button, and the part colours
    p.rect_filled(egui::Rect::from_min_size(pos2(view.left() + 8.0, view.top() + 6.0), vec2(18.0, 7.0)), 3.5, t.accent);
    for (k, col) in [t.bad, t.orange, t.green, t.blue, t.purple].iter().enumerate() {
        p.circle_filled(pos2(view.right() - 8.0 - 8.0 * k as f32, view.top() + 9.5), 2.6, *col);
    }
    if on {
        p.rect_stroke(r, round, Stroke::new(2.0, pal().accent), egui::StrokeKind::Outside);
    } else {
        p.rect_stroke(r, round, Stroke::new(1.0, pal().raise), egui::StrokeKind::Inside);
    }
}

impl Stage {
    pub(super) fn show_panel(&mut self, ui: &mut Ui, w: &mut World, top: f64, min: bool, extra: &mut dyn FnMut(&mut Ui, &mut World)) {
        if min {
            return;
        }
        let area = egui::Rect::from_min_max(self.scr((12.0, top + GRAB_H)), self.scr((self.cw - 12.0, self.ch - INTERACTION_H as f64 - self.safe_bot)));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(area));
        egui::ScrollArea::vertical().id_salt("panel").max_height(area.height()).show(&mut cui, |ui| {
            ui.set_width(area.width() - 2.0);
            self.panel_body(ui, w, extra);
        });
    }

    /// Play, undo, redo; close at the far side.
    fn panel_top(&mut self, ui: &mut Ui, w: &mut World) {
        let t = pal();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let paused = w.clock.paused;
            let (rect, r) = ui.allocate_exact_size(vec2(112.0, ROW_H), Sense::click());
            let p = ui.painter();
            p.rect_filled(rect, ROW_H / 2.0, if r.is_pointer_button_down_on() { t.accent.gamma_multiply(0.8) } else { t.accent });
            let ir = egui::Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(18.0, 18.0));
            self.icons.paint(p, if paused { "Play" } else { "Pause" }, false, ir, t.ink);
            p.text(pos2(rect.left() + 42.0, rect.center().y), Align2::LEFT_CENTER, if paused { "play" } else { "pause" }, FontId::proportional(15.0), t.ink);
            if r.clicked() {
                let from_start = w.set_paused(!paused);
                self.out.push(StageOut::Paused { paused: !paused, from_start });
            }
            for (redo, can) in [(false, self.edits.can_undo()), (true, self.edits.can_redo())] {
                let (rect, r) = ui.allocate_exact_size(vec2(ROW_H, ROW_H), if can { Sense::click() } else { Sense::hover() });
                let p = ui.painter();
                p.rect_filled(rect, ROW_H / 2.0, if can && r.is_pointer_button_down_on() { t.raise } else { t.pad });
                self.icons.paint(p, "Reset", redo, egui::Rect::from_center_size(rect.center(), vec2(18.0, 18.0)), if can { t.fg } else { t.raise });
                if r.clicked() {
                    if redo { self.redo(w) } else { self.undo(w) }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (rect, r) = ui.allocate_exact_size(vec2(ROW_H, ROW_H), Sense::click());
                let p = ui.painter();
                p.rect_filled(rect, ROW_H / 2.0, if r.is_pointer_button_down_on() { t.raise } else { t.pad });
                let (c, d, s) = (rect.center(), 6.0, Stroke::new(2.0, t.fg));
                p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], s);
                p.line_segment([c + vec2(-d, d), c + vec2(d, -d)], s);
                if r.clicked() {
                    self.close_sheet();
                }
            });
        });
        ui.add_space(GAP + 2.0);
    }

    /// The themes as swatches, four to a row on a phone.
    fn theme_card(&mut self, ui: &mut Ui) {
        card(ui, "look", |ui| {
            let gap = 8.0;
            let avail = ui.available_width();
            let cols = (((avail + gap) / (84.0 + gap)).floor() as usize).clamp(2, THEMES.len());
            let tw = ((avail - gap * (cols - 1) as f32) / cols as f32).floor();
            let cur = theme_index();
            for (row, chunk) in THEMES.chunks(cols).enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (k, t) in chunk.iter().enumerate() {
                        let i = row * cols + k;
                        let (r, resp) = ui.allocate_exact_size(vec2(tw, 78.0), Sense::click());
                        swatch(ui, r, t, i == cur);
                        if resp.clicked() && i != cur {
                            self.theme_next = Some(i);
                            self.out.push(StageOut::Theme(t.key));
                            ui.ctx().request_repaint();
                        }
                    }
                });
            }
        });
    }

    /// The shipped worlds, a chip each.
    fn worlds_card(&mut self, ui: &mut Ui) {
        card(ui, "worlds", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, (name, _)) in crate::WORLDS.iter().enumerate() {
                    if choice(ui, name, self.app.world == Some(i)).clicked() {
                        self.out.push(StageOut::LoadWorld(i));
                    }
                }
            });
        });
    }

    /// The keyboard's state and the sound's numbers.
    fn sound_card(&mut self, ui: &mut Ui, w: &mut World, extra: &mut dyn FnMut(&mut Ui, &mut World)) {
        let t = pal();
        card(ui, "keyboard and sound", |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, if self.app.connected { t.green } else { t.dim });
                ui.add(egui::Label::new(RichText::new(if self.app.status.is_empty() { "no keyboard" } else { &self.app.status }).size(13.0).color(t.fg)).wrap());
            });
            let label = if self.app.connected { "connect another keyboard" } else { "connect a keyboard" };
            if pill(ui, label, vec2(ui.available_width(), ROW_H), None, t.fg).clicked() {
                self.out.push(StageOut::ConnectMidi);
            }
            if !self.app.audio.is_empty() {
                ui.add_space(4.0);
                let gap = 6.0;
                let cols = 4usize;
                let cw = ((ui.available_width() - gap * (cols - 1) as f32) / cols as f32).floor();
                for chunk in self.app.audio.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (label, value) in chunk {
                            let (r, _) = ui.allocate_exact_size(vec2(cw, 46.0), Sense::hover());
                            let p = ui.painter();
                            p.rect_filled(r, 10.0, t.deep);
                            p.text(pos2(r.center().x, r.top() + 16.0), Align2::CENTER_CENTER, value, FontId::proportional(14.0), t.fg);
                            p.text(pos2(r.center().x, r.bottom() - 12.0), Align2::CENTER_CENTER, *label, FontId::proportional(10.5), t.caption);
                        }
                    });
                }
            }
            extra(ui, w);
        });
    }

    fn panel_body(&mut self, ui: &mut Ui, w: &mut World, extra: &mut dyn FnMut(&mut Ui, &mut World)) {
        let mut changed = false;
        let mut structural = false;
        let t = pal();
        self.panel_top(ui, w);
        if self.panel_part && self.sel.is_some() {
            // opened from the part's bezel: its settings alone
            let title = self.sel_title(w);
            card(ui, &title, |ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - LABEL_W - 8.0 - VALUE_W - 8.0).max(90.0);
                let (c, s) = self.inspector(ui, w);
                changed |= c;
                structural |= s;
            });
            ui.add_space(48.0);
            if changed || structural {
                self.changed(w, structural);
            }
            return;
        }
        self.theme_card(ui);
        self.worlds_card(ui);
        self.sound_card(ui, w, extra);
        // the cards' grids: a label column, then the control
        let slider_w = |ui: &Ui| (ui.available_width() - LABEL_W - 8.0 - VALUE_W - 8.0).max(90.0);
        let title = self.sel_title(w);
        card(ui, &title, |ui| {
            ui.spacing_mut().slider_width = slider_w(ui);
            let (c, s) = self.inspector(ui, w);
            changed |= c;
            structural |= s;
            if self.sel.is_some() {
                ui.add_space(4.0);
                let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                let p = ui.painter();
                if r.is_pointer_button_down_on() { p.rect_filled(rect, 20.0, t.bad.gamma_multiply(0.15)); }
                p.rect_stroke(rect, 20.0, Stroke::new(1.0, t.bad.gamma_multiply(0.8)), egui::StrokeKind::Inside);
                p.text(rect.center(), Align2::CENTER_CENTER, "delete this part", FontId::proportional(14.0), t.bad);
                if r.clicked() {
                    self.remove_sel(w);
                }
            }
        });
        card(ui, "room", |ui| {
            ui.spacing_mut().slider_width = slider_w(ui);
            egui::Grid::new("room").num_columns(2).min_col_width(LABEL_W).spacing([8.0, 6.0]).show(ui, |ui| {
                changed |= choice_row(ui, "mode", &Key::Space("mode"), w, &VERB_MODES);
                changed |= choice_row(ui, "color", &Key::Space("color"), w, &VERB_COLORS);
                for (k, l, a, b, st) in [("wet", "wet", 0.0, 1.5, 0.001), ("size", "size", 0.0, 1.0, 0.01), ("decay", "decay s", 0.2, 60.0, 0.01),
                    ("highCut", "high cut Hz", 1000.0, 20000.0, 10.0), ("shimmer", "shimmer", 0.0, 1.0, 0.01)]
                {
                    changed |= key_row(ui, l, &Key::Space(k), w, a, b, st);
                }
                changed |= toggle_row(ui, "freeze", &Key::Space("freeze"), w);
            });
        });
        card(ui, "master", |ui| {
            ui.spacing_mut().slider_width = slider_w(ui);
            egui::Grid::new("master").num_columns(2).min_col_width(LABEL_W).spacing([8.0, 6.0]).show(ui, |ui| {
                changed |= key_row(ui, "volume", &Key::S("master"), w, 0.0, 1.5, 0.01);
                let s1 = key_row(ui, "bpm lock", &Key::S("bpm"), w, 0.0, 300.0, 1.0);
                let s2 = key_row(ui, "beats/bar", &Key::S("beats"), w, 1.0, 16.0, 1.0);
                structural |= s1 || s2;
                // ratio snap and global ratio snap: one universal size ladder from the base unit up
                ui.label("ratio snap");
                let ron = w.ratios_on();
                if switch(ui, ron).clicked() {
                    self.set_ratios(w, !ron);
                }
                ui.end_row();
                ui.label("global snap");
                let on = w.grid_on();
                if switch(ui, on).clicked() {
                    self.set_grid(w, !on, w.grid_base());
                }
                ui.end_row();
                ui.label("base unit");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for b in cogs_sim::GRID_BASES {
                        if choice(ui, &format!("1/{b}"), w.grid_base() == b).clicked() && w.grid_base() != b {
                            if w.grid_on() {
                                self.set_grid(w, true, b);
                            } else {
                                w.s.grid_base = b;
                                changed = true;
                            }
                        }
                    }
                });
                ui.end_row();
            });
            // the sizes the ladder allows: the choices want the card's width
            ui.label(RichText::new("ratio ladder").color(t.fg));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for (i, name) in cogs_sim::grid::GRID_SETS.iter().enumerate() {
                    let on = w.grid_set() == i;
                    if choice(ui, name, on).clicked() && !on {
                        if w.grid_on() {
                            self.set_grid_with(w, true, w.grid_base(), i as f64);
                        } else {
                            w.s.grid_set = i as f64;
                            changed = true;
                        }
                    }
                }
            });
        });
        card(ui, "line amp · climax", |ui| {
            ui.spacing_mut().slider_width = slider_w(ui);
            egui::Grid::new("climax").num_columns(2).min_col_width(LABEL_W).spacing([8.0, 6.0]).show(ui, |ui| {
                changed |= toggle_row(ui, "line amp", &Key::Climax("on"), w);
                for (k, l, a, b, st) in [("drive", "drive dB", -6.0, 12.0, 0.1), ("sat", "saturation %", 0.0, 150.0, 1.0)] {
                    changed |= key_row(ui, l, &Key::Climax(k), w, a, b, st);
                }
                changed |= toggle_row(ui, "class A", &Key::Climax("classA"), w);
                for (k, l, a, b, st) in [("excite", "excite", 0.0, 10.0, 0.1), ("air", "air", 0.0, 10.0, 0.1), ("airFreq", "air Hz", 5000.0, 16000.0, 100.0),
                    ("low", "low boost", 0.0, 10.0, 0.1), ("lowFreq", "low Hz", 40.0, 500.0, 1.0), ("high", "high boost", 0.0, 10.0, 0.1),
                    ("highFreq", "high Hz", 150.0, 5000.0, 10.0), ("mix", "mix", 0.0, 1.0, 0.01), ("out", "out dB", -24.0, 6.0, 0.1)]
                {
                    changed |= key_row(ui, l, &Key::Climax(k), w, a, b, st);
                }
            });
        });
        card(ui, "file", |ui| {
            let half = ((ui.available_width() - 8.0) / 2.0).floor();
            ui.horizontal(|ui| {
                if pill(ui, "save file", vec2(half, ROW_H), None, t.fg).clicked() {
                    self.out.push(StageOut::SaveFile { name: cogs_file_name(), text: cogs_file(w) });
                }
                if pill(ui, "open file", vec2(half, ROW_H), None, t.fg).clicked() {
                    self.out.push(StageOut::OpenFile);
                }
            });
            if let Some(m) = &self.file_msg {
                ui.label(RichText::new(m).size(12.5).color(t.caption));
            }
        });
        // what throws the machine away asks twice
        card(ui, "start over", |ui| {
            let half = ((ui.available_width() - 8.0) / 2.0).floor();
            ui.horizontal(|ui| {
                if self.confirm_button(ui, "demo", "load the demo", "tap again", half) {
                    let paused = w.clock.paused;
                    *w = World::demo();
                    w.set_paused(paused);
                    self.loaded(w);
                    self.fly_fit(w);
                    self.out.push(StageOut::Changed);
                }
                if self.confirm_button(ui, "clear", "clear the machine", "tap again", half) {
                    let mut j = w.serialize();
                    for k in ["cogs", "arms", "pads", "readers", "belts", "strings", "cams", "pits", "probes", "fields"] {
                        j[k] = serde_json::json!([]);
                    }
                    if w.reload(&j).is_ok() {
                        self.loaded(w);
                        self.out.push(StageOut::Changed);
                    }
                }
            });
            let armed = self.confirm.filter(|(_, at)| self.now - at < 3.0).map(|(k, _)| k);
            if let Some(k) = armed {
                ui.label(RichText::new(if k == "demo" { "tap again to replace this machine with the demo" } else { "tap again to remove every part" }).size(12.5).color(t.bad));
            }
        });
        card(ui, "", |ui| {
            egui::CollapsingHeader::new(RichText::new("ADVANCED").size(11.0).color(t.caption)).id_salt("advanced").show(ui, |ui| {
                ui.spacing_mut().slider_width = slider_w(ui);
                legend(ui, "world");
                egui::Grid::new("world-s").num_columns(2).min_col_width(LABEL_W).spacing([8.0, 6.0]).show(ui, |ui| {
                    let s = &mut w.s;
                    for (l, v, a, b, st, solve) in [("seed", &mut s.seed, 0.0, 9999.0, 1.0, false), ("mesh tol", &mut s.mesh_tol, 0.0, 20.0, 0.5, true),
                        ("coax tol", &mut s.coax_tol, 0.0, 20.0, 0.5, true), ("snap tol", &mut s.snap_tol, 0.0, 60.0, 1.0, false), ("v ref px/s", &mut s.v_ref, 20.0, 3000.0, 1.0, false),
                        ("vel curve", &mut s.vel_curve, 0.1, 3.0, 0.01, false), ("lookahead s", &mut s.lookahead, 0.12, 0.5, 0.005, false), ("step rad", &mut s.max_step, 0.005, 0.3, 0.005, false),
                        ("zoom", &mut s.zoom, super::ZMIN, super::ZMAX, 0.01, false)]
                    {
                        if let Some(x) = num_row(ui, l, *v, a, b, st) {
                            *v = x;
                            changed = true;
                            structural |= solve;
                        }
                    }
                    for (l, v) in [("windows", &mut s.windows), ("ids", &mut s.ids)] {
                        ui.label(l);
                        let on = *v != 0.0;
                        if switch(ui, on).clicked() {
                            *v = if on { 0.0 } else { 1.0 };
                            changed = true;
                        }
                        ui.end_row();
                    }
                });
                legend(ui, "space");
                egui::Grid::new("space-all").num_columns(2).min_col_width(LABEL_W).spacing([8.0, 6.0]).show(ui, |ui| {
                    changed |= key_row(ui, "dry", &Key::Space("dry"), w, 0.0, 1.0, 0.001);
                    for (k, a, b) in [("predelay", 0.0, 500.0), ("attack", 0.0, 1.0), ("early", 0.0, 1.0), ("late", 0.0, 1.0), ("modRate", 0.05, 10.0), ("modDepth", 0.0, 1.0),
                        ("lowCut", 10.0, 1000.0), ("bassMult", 0.25, 4.0), ("bassXover", 50.0, 2000.0), ("highShelf", -24.0, 0.0), ("highFreq", 500.0, 16000.0),
                        ("earlyLate", 0.0, 1.0), ("width", 0.0, 1.5), ("shimmerPitch", -12.0, 24.0)]
                    {
                        let st = if b - a >= 100.0 { 1.0 } else { 0.01 };
                        changed |= key_row(ui, k, &Key::Space(k), w, a, b, st);
                    }
                });
                legend(ui, "stats");
                ui.label(RichText::new(format!("t={:.2} {} · events {} · steps {}", w.clock.view, if w.clock.paused { "paused" } else { "run" }, w.stats.events, w.stats.steps)).size(12.5).color(t.caption));
                ui.label(RichText::new(format!("world: c{} a{} p{} r{} b{} s{} cam{} sph{} pr{} fx{}", w.cogs.len(), w.arms.len(), w.pads.len(), w.readers.len(), w.belts.len(),
                    w.strings.len(), w.cams.len(), w.pits.len(), w.probes.len(), w.fields.len())).size(12.5).color(t.caption));
                legend(ui, "json");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("export").clicked() {
                        self.json = w.to_string();
                        self.file_msg = Some("ok".into());
                    }
                    if ui.button("import").clicked() {
                        let text = self.json.clone();
                        let msg = self.open_text(w, &text);
                        self.file_msg = Some(msg);
                    }
                });
                ui.add(egui::TextEdit::multiline(&mut self.json).desired_rows(4).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
            });
        });
        ui.add_space(48.0);
        if changed || structural {
            self.changed(w, structural);
        }
    }

    /// A button that acts on its second tap within 3 s; the first lights it in the warning colour and says so.
    fn confirm_button(&mut self, ui: &mut Ui, id: &'static str, label: &str, again: &str, width: f32) -> bool {
        let t = pal();
        let armed = self.confirm.map_or(false, |(k, at)| k == id && self.now - at < 3.0);
        let r = if armed { pill(ui, again, vec2(width, ROW_H), Some(t.bad), t.ink) } else { pill(ui, label, vec2(width, ROW_H), None, t.fg) };
        if !r.clicked() {
            return false;
        }
        if armed {
            self.confirm = None;
            return true;
        }
        self.confirm = Some((id, self.now));
        self.buzz(10);
        false
    }
}

/// The cards' slider: a track filled in the accent up to the value (from zero when the range spans it), a small solid
/// thumb with a wider grip than it draws, and the value in a box of its own (tabular figures, editable by dragging or
/// typing). Only shows the value until a finger moves it: drawing must not round or clamp what the machine holds.
pub(super) fn slider(ui: &mut Ui, v: f64, lo: f64, hi: f64, step: f64) -> Option<f64> {
    let t = pal();
    let mut out = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let w = ui.spacing().slider_width.max(60.0);
        let (rect, r) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click_and_drag());
        let pad = 9.0;
        let (x0, x1) = (rect.left() + pad, rect.right() - pad);
        let frac = |x: f64| (((x - lo) / (hi - lo)).clamp(0.0, 1.0)) as f32;
        let xat = |x: f64| x0 + (x1 - x0) * frac(x);
        if (r.dragged() || r.clicked()) && hi > lo {
            if let Some(p) = r.interact_pointer_pos() {
                let f = ((p.x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64;
                let mut x = lo + (hi - lo) * f;
                if step > 0.0 { x = (lo + ((x - lo) / step).round() * step).clamp(lo, hi) }
                if (x - v).abs() > step.abs() * 1e-6 { out = Some(x) }
            }
        }
        let shown = out.unwrap_or(v);
        let p = ui.painter();
        let cy = rect.center().y;
        let track = egui::Rect::from_min_max(pos2(x0, cy - 3.0), pos2(x1, cy + 3.0));
        p.rect_filled(track, 3.0, t.deep);
        let from = if lo < 0.0 && hi > 0.0 { xat(0.0) } else { x0 };
        let at = xat(shown);
        let (a, b) = if at < from { (at, from) } else { (from, at) };
        if b > a { p.rect_filled(egui::Rect::from_min_max(pos2(a, cy - 3.0), pos2(b, cy + 3.0)), 3.0, t.accent); }
        let held = r.dragged() || r.is_pointer_button_down_on();
        p.circle_filled(pos2(at, cy), if held { 9.0 } else { 7.5 }, t.fg);
        // the value
        let dec = if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else if step >= 0.01 { 2 } else { 3 };
        let mut x = shown;
        ui.style_mut().override_font_id = Some(FontId::monospace(13.0));
        let dr = ui.add_sized([VALUE_W, 32.0], egui::DragValue::new(&mut x).speed(step.max((hi - lo) / 400.0)).range(lo..=hi).clamp_existing_to_range(false).fixed_decimals(dec));
        if dr.changed() && (x - v).abs() > step.abs() * 1e-6 { out = Some(x) }
    });
    out
}
