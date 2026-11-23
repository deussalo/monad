//! The deck sheet's Mod page: the deck's eight macros and the knobs they move, the synth editor's way. Tap a macro's
//! chip to arm it, then drag a knob to set how far that macro moves it (an arc inside the knob's ring, a route); double
//! tap a knob with its macro armed to take the route away. Unarmed, a knob turns itself, as on the other pages. The
//! macros' own knobs set where each rests; one a cam, probe or LFO turns shows where that has it, and by what.

use super::pen::*;
use super::*;
use crate::wave_ui::{card, knob_face, KnobFace, KNOB_FINE, KNOB_H, KNOB_TRAVEL, KNOB_W};
use cogs_sim::deck_mod::*;
use cogs_sim::Deck;
use egui::{vec2, Color32, RichText, Shape, Stroke};
use std::f32::consts::PI;

/// What a finger did to a mod knob: what it is dragging (a value or a route's depth) now, and a double tap.
struct Turn { to: Option<f64>, reset: bool }

/// A knob face with routes' arcs inside its ring, dragged from `v0` within lo .. hi (a full sweep of 0 .. 1 over
/// KNOB_TRAVEL points, finer as the finger strays sideways).
#[allow(clippy::too_many_arguments)]
fn mod_knob(ui: &mut egui::Ui, id: (&str, usize), wd: f32, label: &str, text: &str, text_col: Color32, n: f64, zero: f64, v0: f64, lo: f64, hi: f64,
    arcs: &[(f64, Color32)], live: Option<f64>, ring: Option<Color32>) -> Turn {
    let (rect, resp) = ui.allocate_exact_size(vec2(wd, KNOB_H), egui::Sense::click_and_drag());
    let key = egui::Id::new(("deck-mod-knob", id.0, id.1));
    let mut to = None;
    if resp.drag_started() {
        let x0 = resp.interact_pointer_pos().map_or(rect.center().x, |p| p.x);
        ui.data_mut(|m| m.insert_temp(key, (v0, 0.0f64, x0)));
    }
    if resp.dragged() {
        if let Some((a, mut acc, x0)) = ui.data(|m| m.get_temp::<(f64, f64, f32)>(key)) {
            let px = resp.interact_pointer_pos().map_or(x0, |p| p.x);
            let fine = 1.0 + (px - x0).abs() as f64 / KNOB_FINE;
            acc += -resp.drag_delta().y as f64 / (KNOB_TRAVEL * fine);
            ui.data_mut(|m| m.insert_temp(key, (a, acc, x0)));
            to = Some((a + acc).clamp(lo, hi));
        }
    }
    let tk: Vec<f32> = if zero > 0.0 { vec![zero as f32] } else { Vec::new() };
    knob_face(ui.painter(), rect, KnobFace { n: n as f32, zero: zero as f32, pressed: resp.is_pointer_button_down_on(), ring, ticks: &tk, live: live.map(|x| x as f32),
        label, label_col: pal().caption, value: text, value_col: text_col, value_y: 71.0 }, |p, c| {
        let (a0, sw) = (PI * 0.75, PI * 1.5);
        let mut r = 16.0;
        let nf = n as f32;
        for &(amt, col) in arcs {
            let (a, b) = (nf.min(nf + amt as f32).max(0.0), nf.max(nf + amt as f32).min(1.0));
            p.add(Shape::line(arc_pts(c, r, a0 + sw * a, a0 + sw * b + 0.001), Stroke::new(3.0, col)));
            r -= 4.0;
            if r < 6.0 { break }
        }
    });
    Turn { to, reset: resp.double_clicked() }
}
fn arc_pts(c: egui::Pos2, r: f32, a0: f32, a1: f32) -> Vec<egui::Pos2> {
    let n = (((a1 - a0).abs() * r / 3.0).ceil() as usize).max(2);
    (0..=n).map(|k| { let a = a0 + (a1 - a0) * k as f32 / n as f32; c + vec2(a.cos(), a.sin()) * r }).collect()
}
/// Macro m's colour: the synth editor's macro orange, each a little apart so two routes on one knob tell apart.
pub(super) fn mac_col(m: usize) -> Color32 {
    let base = pal().orange;
    if m % 2 == 0 { base } else { alpha(base, 0.62) }
}
/// A knob's value as the deck sheet writes it.
fn knob_text(k: usize, x: f64) -> String {
    match k {
        K_LEVEL => format!("{}%", (x * 100.0).round()),
        K_PITCH => { let n = x.round() as i32; if n == 0 { "0 st".into() } else if n < 0 { format!("−{} st", -n) } else { format!("+{n} st") } }
        K_FILTER => super::deck::filter_text(x),
        K_RES => format!("{}%", (x * 100.0).round()),
        _ => if x.abs() < 0.05 { "0 dB".into() } else { format!("{x:+.1} dB") },
    }
}
/// Set knob k of deck d to place n (0 .. 1) on its sweep, with the deck sheet's own steps and detents.
fn set_knob(d: &mut Deck, k: usize, n: f64) {
    let x = knob_denorm(k, n);
    match k {
        K_LEVEL => d.level = (x * 100.0).round() / 100.0,
        K_PITCH => { let s = x.round().clamp(-PITCH_SPAN, PITCH_SPAN); d.oct = (s / 12.0).trunc(); d.semi = s - d.oct * 12.0 }
        K_FILTER => d.filter = if x.abs() < 0.04 { 0.0 } else { (x * 200.0).round() / 200.0 },
        K_RES => d.res = (x * 100.0).round() / 100.0,
        _ => d.eq[k - K_LOW] = if x.abs() < 0.75 { 0.0 } else { (x * 2.0).round() / 2.0 },
    }
}
fn reset_knob(d: &mut Deck, k: usize) {
    match k {
        K_LEVEL => d.level = Deck::default().level,
        K_PITCH => { d.oct = 0.0; d.semi = 0.0 }
        K_FILTER => d.filter = 0.0,
        K_RES => d.res = 0.0,
        _ => d.eq[k - K_LOW] = 0.0,
    }
}
const KNOB_NAMES: [&str; 7] = ["level", "pitch", "filter", "resonance", "low", "mid", "high"];

/// What turns each of deck `id`'s macros: "cam 3", "probe 5", "lfo 2".
pub(super) fn deck_drivers(w: &World, id: u32) -> [Vec<String>; DECK_MACROS] {
    let mut who: [Vec<String>; DECK_MACROS] = Default::default();
    let me = Part::Deck(id);
    let mut put = |m: i64, s: String| { let i = (m - 1).clamp(0, 7) as usize; if !who[i].contains(&s) { who[i].push(s) } };
    for m in &w.cams { for l in m.more.iter().filter(|l| l.to == me) { put(l.macro_, format!("cam {}", m.id)) } }
    for p in &w.probes {
        if p.to == Some(me) { put(p.macro_, format!("probe {}", p.id)) }
        for l in p.more.iter().filter(|l| l.to == me) { put(l.macro_, format!("probe {}", p.id)) }
    }
    for o in &w.lfos { for l in o.more.iter().filter(|l| l.to == me) { put(l.macro_, format!("lfo {}", o.id)) } }
    who
}

impl Stage {
    /// The Mod page of deck `id` (its record `d`, edited in place). What to say in the header, if anything.
    pub(super) fn deck_mod_page(&mut self, ui: &mut egui::Ui, w: &World, id: u32, d: &mut Deck) -> Option<String> {
        let mut say = None;
        let mac_now = w.deck_macros(id, w.clock.view);
        let driven = w.deck_driven(id);
        let who = deck_drivers(w, id);
        if driven.iter().any(|x| *x) { ui.ctx().request_repaint_after(std::time::Duration::from_millis(33)) }
        let arm = self.deck_arm.filter(|m| (*m as usize) < DECK_MACROS);
        // the macros: tap one to arm it
        card(ui, "macros", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                // eight across, sharing the width
                let cw = ((ui.available_width() - 7.0 * 4.0) / 8.0).floor().max(30.0);
                for m in 0..DECK_MACROS {
                    let on = arm == Some(m as u8);
                    let (rect, r) = ui.allocate_exact_size(vec2(cw, 30.0), egui::Sense::click());
                    let p = ui.painter();
                    let col = mac_col(m);
                    if on { p.rect_filled(rect, 15.0, col); } else { p.rect_stroke(rect, 15.0, Stroke::new(1.0, alpha(col, 0.7)), egui::StrokeKind::Inside); }
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, format!("M{}", m + 1), egui::FontId::proportional(12.0), if on { pal().ink } else { col });
                    // a dot: it moves a knob; a ring round the dot: something turns it
                    let c = pos2(rect.right() - 6.0, rect.top() + 6.0);
                    if d.mods.routed(m as u8) && !on { ui.painter().circle_filled(c, 2.5, mac_col(m)); }
                    if driven[m] { ui.painter().circle_stroke(c, 4.0, Stroke::new(1.0, pal().sel)); }
                    if r.clicked() { self.deck_arm = if on { None } else { Some(m as u8) }; self.buzz(3) }
                }
            });
            let hint = match arm {
                Some(m) => format!("M{} armed: drag a knob to set how far it moves it, double tap to remove", m + 1),
                None => "tap a macro, then drag a knob to route it".into(),
            };
            ui.label(RichText::new(hint).size(10.5).color(if arm.is_some() { pal().fg } else { pal().dim }));
            ui.add_space(2.0);
            // where each rests (or where what turns it has it)
            let per = if ui.available_width() >= 8.0 * KNOB_W + 28.0 { 8 } else { 4 };
            let kw = ((ui.available_width() - 4.0 * (per as f32 - 1.0)) / per as f32).floor().max(KNOB_W);
            for row in (0..DECK_MACROS).collect::<Vec<_>>().chunks(per) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for &m in row {
                        let rest = d.mods.mac[m];
                        let n = if driven[m] { mac_now[m] } else { rest };
                        let txt = if driven[m] { who[m].first().cloned().unwrap_or_else(|| "turned".into()) } else { format!("{}%", (rest * 100.0).round()) };
                        let t = mod_knob(ui, ("mac", m), kw, &format!("M{}", m + 1), &txt, if driven[m] { pal().sel } else { pal().bright }, n, 0.0, rest, 0.0, 1.0, &[],
                            None, (arm == Some(m as u8)).then(|| mac_col(m)));
                        if let Some(v) = t.to { d.mods.mac[m] = (v * 100.0).round() / 100.0; say = Some(format!("M{} · rests at {}%", m + 1, (d.mods.mac[m] * 100.0).round())) }
                        if t.reset { d.mods.mac[m] = 0.0 }
                    }
                });
            }
        });
        // the knobs, each with its routes
        card(ui, "knobs", |ui| {
            let per = 4;
            let kw = ((ui.available_width() - 4.0 * (per as f32 - 1.0)) / per as f32).floor().max(KNOB_W);
            for row in (0..DECK_KNOBS.len()).collect::<Vec<_>>().chunks(per) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for &k in row {
                        let own = knob_value(d, k);
                        let n = knob_norm(k, own);
                        let (lo, hi) = knob_range(k);
                        let zero = if lo < 0.0 && hi > 0.0 { knob_norm(k, 0.0) } else { 0.0 };
                        let arcs: Vec<(f64, Color32)> = d.mods.routes.iter().filter(|r| r.dst as usize == k).map(|r| (r.amt, mac_col(r.src as usize))).collect();
                        let moved = (!arcs.is_empty()).then(|| knob_norm(k, knob_moved(d, k, &mac_now)));
                        let routed = arm.map(|m| d.mods.amt(m, k as u8));
                        let (txt, col) = match (arm, routed) {
                            (Some(m), Some(a)) if a != 0.0 => (format!("M{} {}{}", m + 1, if a > 0.0 { "+" } else { "" }, (a * 100.0).round()), mac_col(m as usize)),
                            _ => (knob_text(k, own), pal().bright),
                        };
                        let v0 = match arm { Some(m) => d.mods.amt(m, k as u8), None => n };
                        let (vlo, vhi) = if arm.is_some() { (-1.0, 1.0) } else { (0.0, 1.0) };
                        let t = mod_knob(ui, ("knob", k), kw, KNOB_NAMES[k], &txt, col, n, zero, v0, vlo, vhi, &arcs, moved, arm.map(|m| mac_col(m as usize)));
                        match arm {
                            Some(m) => {
                                if let Some(a) = t.to {
                                    let a = (a * 100.0).round() / 100.0;
                                    d.mods.set(m, k as u8, a);
                                    say = Some(format!("M{} to {} · {}{}%", m + 1, KNOB_NAMES[k], if a > 0.0 { "+" } else { "" }, (a * 100.0).round()));
                                }
                                if t.reset { d.mods.set(m, k as u8, 0.0); say = Some(format!("M{} to {} · removed", m + 1, KNOB_NAMES[k])) }
                            }
                            None => {
                                if let Some(v) = t.to { set_knob(d, k, v) }
                                if t.reset { reset_knob(d, k) }
                            }
                        }
                    }
                });
            }
            // the routes in words, for a deck that has some
            if !d.mods.routes.is_empty() {
                ui.add_space(2.0);
                let mut rs = d.mods.routes.clone();
                rs.sort_by_key(|r| (r.src, r.dst));
                let txt = rs.iter().map(|r| format!("M{}: {} {}{}", r.src + 1, KNOB_NAMES[r.dst as usize], if r.amt > 0.0 { "+" } else { "" }, (r.amt * 100.0).round())).collect::<Vec<_>>().join(" · ");
                ui.label(RichText::new(txt).size(10.5).color(pal().caption));
                if ui.add_sized([96.0, 32.0], egui::Button::new(RichText::new("clear routes").size(11.5))).clicked() {
                    d.mods.routes.clear();
                    say = Some("routes cleared".into());
                    self.buzz(4);
                }
            }
        });
        say
    }
}
