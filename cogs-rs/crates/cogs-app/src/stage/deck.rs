//! Turntables on the stage: a deck disc's face (its loop's waveform round the record, the label, the stylus line), the
//! samples folder as the stage knows it, and the deck sheet: the folder's files to choose from, the loop picked on the
//! sample's waveform (the whole sample above, the loop close up below, its ends dragged), vinyl or hold, flip, level.

use super::pen::*;
use super::sheet::SheetKind;
use super::*;
use cogs_sim::{Cog, Deck};
use egui::{vec2, Align2, FontId, RichText, Stroke};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A sample's loudness over time, for drawing: the peak of each of `bins` equal spans.
#[derive(Clone, Debug)]
pub struct Peaks { pub secs: f64, pub bins: Arc<Vec<f32>>, /** where its transients start (seconds) */ pub onsets: Arc<Vec<f64>>,
    /// the waveform close up, for a zoomed strip: the mid's lowest and highest (signed, of i16::MAX) in each stretch of
    /// `fine_dt` seconds (a few samples)
    pub fine: Arc<Vec<[i16; 2]>>, pub fine_dt: f64 }
/// The fine waveform: at most this many stretches (so a long song's costs a few MB), each at least FINE_MIN samples.
const FINE_MAX: usize = 1 << 20;
const FINE_MIN: usize = 1;
/// A sample's waveform close up (`Peaks::fine`, `fine_dt`).
pub fn fine_bins(l: &[f32], r: &[f32], sr: f64) -> (Vec<[i16; 2]>, f64) {
    let n = l.len().min(r.len());
    if n == 0 || sr <= 0.0 { return (Vec::new(), 1.0) }
    let k = FINE_MIN.max(n.div_ceil(FINE_MAX));
    let q = |v: f32| (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
    let v = (0..n.div_ceil(k)).map(|b| {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for i in b * k..((b + 1) * k).min(n) { let m = 0.5 * (l[i] + r[i]); lo = lo.min(m); hi = hi.max(m) }
        [q(lo), q(hi)]
    }).collect();
    (v, k as f64 / sr)
}
impl Peaks {
    pub fn of(s: &cogs_dsp::Sample) -> Peaks { Self::with_onsets(s, &cogs_dsp::onset::detect(s)) }
    /// As `of`, with the sample's transients already found.
    pub fn with_onsets(s: &cogs_dsp::Sample, ons: &[cogs_dsp::onset::Onset]) -> Peaks {
        const N: usize = 4096;
        let n = s.l.len().max(1);
        let mut bins = vec![0f32; N.min(n)];
        let k = bins.len();
        for (i, (l, r)) in s.l.iter().zip(s.r.iter()).enumerate() {
            let b = i * k / n;
            bins[b] = bins[b].max(l.abs()).max(r.abs());
        }
        let (fine, fine_dt) = fine_bins(&s.l, &s.r, s.sr);
        Peaks { secs: s.secs(), bins: Arc::new(bins), onsets: Arc::new(ons.iter().map(|o| (o.t - cogs_dsp::onset::LEAD).max(0.0)).collect()),
            fine: Arc::new(fine), fine_dt }
    }
    /// The transient nearest t (seconds), if the sample has any.
    pub fn nearest_onset(&self, t: f64) -> Option<f64> {
        self.onsets.iter().copied().min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    }
    /// The peak between two times in seconds (0 outside the sample).
    /// The waveform's lowest and highest (-1 .. 1) from t0 to t1, close up; None without the fine levels.
    pub fn fine_range(&self, t0: f64, t1: f64) -> Option<(f32, f32)> {
        let k = self.fine.len();
        if k == 0 { return None }
        let a = (t0 / self.fine_dt).floor().max(0.0) as usize;
        let b = ((t1 / self.fine_dt).floor().max(0.0) as usize).max(a);
        if a >= k { return Some((0.0, 0.0)) }
        let (lo, hi) = self.fine[a..=b.min(k - 1)].iter().fold((i16::MAX, i16::MIN), |(lo, hi), m| (lo.min(m[0]), hi.max(m[1])));
        Some((lo as f32 / i16::MAX as f32, hi as f32 / i16::MAX as f32))
    }
    pub fn peak(&self, t0: f64, t1: f64) -> f32 {
        let k = self.bins.len();
        if k == 0 || self.secs <= 0.0 { return 0.0 }
        let at = |t: f64| ((t / self.secs) * k as f64).floor();
        let (a, b) = (at(t0.min(t1)), at(t0.max(t1)));
        if b < 0.0 || a >= k as f64 { return 0.0 }
        let (a, b) = (a.max(0.0) as usize, (b.max(0.0) as usize).min(k - 1));
        self.bins[a..=b].iter().copied().fold(0.0, f32::max)
    }
}

/// The samples folder as the app found it, and what is in memory now.
#[derive(Clone, Debug, Default)]
pub struct SampleLib {
    /// The folder's name, once one is chosen; this platform has none to choose when `can_pick` is false.
    pub folder: Option<String>,
    pub can_pick: bool,
    /// Its audio files, by name.
    pub files: Vec<String>,
    /// Samples in memory.
    pub peaks: HashMap<String, Peaks>,
    pub loading: HashSet<String>,
    pub failed: HashMap<String, String>,
}
impl SampleLib {
    /// A deck's sample as it stands: in memory, on its way, failed, or not in the folder.
    pub fn state(&self, name: &str) -> &'static str {
        if name.is_empty() { "no sample" }
        else if self.peaks.contains_key(name) { "" }
        else if self.loading.contains(name) { "loading" }
        else if self.failed.contains_key(name) { "can't read" }
        else if self.folder.is_some() && !self.files.iter().any(|f| f == name) { "missing" }
        else { "not loaded" }
    }
}

/// The app's side of the samples, the same on every platform: the folder's listing and each load's outcome come in;
/// the samples the decks name are asked for, and the ones none names any more let go (a track is tens of megabytes).
#[derive(Default)]
pub struct SampleHost { pub lib: SampleLib, dirty: bool }
impl SampleHost {
    pub fn listed(&mut self, folder: Option<String>, files: Vec<String>, can_pick: bool) {
        self.lib.can_pick = can_pick;
        self.lib.folder = folder;
        self.lib.files = files;
        self.lib.failed.clear();
        self.dirty = true;
    }
    /// A load came back; on failure, what to tell the user.
    pub fn loaded(&mut self, name: String, r: Result<Peaks, String>) -> Option<String> {
        self.lib.loading.remove(&name);
        self.dirty = true;
        match r {
            Ok(p) => { self.lib.failed.remove(&name); self.lib.peaks.insert(name, p); None }
            Err(e) => {
                let msg = if name.is_empty() { e.clone() } else { format!("{name}: {e}") };
                if !name.is_empty() { self.lib.failed.insert(name, e); }
                Some(msg)
            }
        }
    }
    /// Load this one now (a file just chosen), unless it is in memory or on its way.
    pub fn want(&mut self, name: &str, load: &mut dyn FnMut(&str)) {
        if name.is_empty() || self.lib.peaks.contains_key(name) || self.lib.loading.contains(name) { return }
        self.lib.failed.remove(name);
        self.lib.loading.insert(name.into());
        self.dirty = true;
        load(name);
    }
    /// Each frame: load what the decks name and the folder has; let go of what no deck names. The stage's copy, when
    /// anything changed.
    pub fn step(&mut self, w: &World, load: &mut dyn FnMut(&str), unload: &mut dyn FnMut(&str)) -> Option<Arc<SampleLib>> {
        let named: HashSet<String> = w.cogs.iter().filter_map(|c| c.deck()).map(|d| d.sample).filter(|s| !s.is_empty()).collect();
        for n in &named {
            let l = &mut self.lib;
            if l.peaks.contains_key(n) || l.loading.contains(n) || l.failed.contains_key(n) || !l.files.iter().any(|f| f == n) { continue }
            l.loading.insert(n.clone());
            load(n);
            self.dirty = true;
        }
        let gone: Vec<String> = self.lib.peaks.keys().filter(|k| !named.contains(*k)).cloned().collect();
        for k in gone {
            unload(&k);
            self.lib.peaks.remove(&k);
            self.dirty = true;
        }
        if std::mem::take(&mut self.dirty) { Some(Arc::new(self.lib.clone())) } else { None }
    }
}

/// The radius the stylus reads at, as a part of the disc's (cogs-sim deck.rs reads there too).
pub const GROOVE: f64 = cogs_sim::deck::GROOVE;

/// A deck disc's face: the loop's waveform round the record, turning with it; the label in the middle.
pub fn draw_deck_face(pen: &Pen, c: &Cog, th: f64, x: f64, y: f64, lib: Option<&SampleLib>) {
    let px = pen.px();
    let r = c.radius();
    let d = c.deck().unwrap_or_default();
    let (r0, r1) = (r * 0.3, r * 0.93);
    pen.annulus(x, y, r0, r1, DEEP);
    for k in 0..4 {
        pen.circle(x, y, r0 + (r1 - r0) * (0.2 + 0.2 * k as f64), 1.0, FAINT);
    }
    let dir = if d.flip { -1.0 } else { 1.0 };
    let peaks = lib.and_then(|l| l.peaks.get(&d.sample));
    let (mid, half) = (r * GROOVE, (r1 - r0) / 2.0 * 0.95);
    // the loop round the record: the point at angle th - dir * u * TAU is u of the way through the loop
    let n = ((TAU * r / px / 2.5) as usize).clamp(48, 360);
    let icon = lib.is_none();
    if peaks.is_some() || icon {
        for k in 0..n {
            let (u0, u1) = (k as f64 / n as f64, (k + 1) as f64 / n as f64);
            let a = th - dir * (u0 + u1) / 2.0 * TAU;
            let p = match peaks {
                Some(pk) => pk.peak(d.start + u0 * d.len, d.start + u1 * d.len) as f64,
                None => 0.25 + 0.6 * ((k as f64 * 0.7).sin() * (k as f64 * 0.13).cos()).abs(),
            };
            let h = (p.min(1.0).sqrt() * half).max(0.6 * px);
            let (ca, sa) = (a.cos(), a.sin());
            pen.line(x + ca * (mid - h), y + sa * (mid - h), x + ca * (mid + h), y + sa * (mid + h), 1.0, if icon { DIM } else { READ });
        }
        // the loop's seam
        pen.line(x + th.cos() * r0, y + th.sin() * r0, x + th.cos() * r1, y + th.sin() * r1, 1.5, HOT);
    }
    pen.fill(x, y, r0 * 0.92, if peaks.is_some() || icon { PURPLE } else { RAISE });
    if let Some(l) = lib {
        let s = l.state(&d.sample);
        let size = (r0 * 0.32 / px).clamp(0.0, 13.0) as f32;
        if size >= 6.0 {
            let name = if d.sample.is_empty() { String::new() } else { short(&d.sample, 14) };
            let ink = if s.is_empty() { INK } else { DIM };
            if !name.is_empty() { pen.text(x, y - r0 * 0.12, &name, size, ink, Align2::CENTER_CENTER) }
            if !s.is_empty() { pen.text(x, y + r0 * if name.is_empty() { 0.0 } else { 0.28 }, s, size * 0.85, if s == "missing" || s == "can't read" { BAD } else { FG }, Align2::CENTER_CENTER) }
        }
    }
}
fn short(s: &str, n: usize) -> String {
    let stem = s.rsplit_once('.').map_or(s, |(a, _)| a);
    if stem.chars().count() <= n { stem.into() } else { stem.chars().take(n - 1).collect::<String>() + "…" }
}

/// The sheet's strips: the whole sample, and the loop close up.
const OVER_H: f32 = 44.0;
const DETAIL_H: f32 = 84.0;

/// What a finger on a strip is doing: moving the loop's start, its end, or the whole loop; from where.
#[derive(Clone, Copy, Debug)]
pub struct DeckDrag { what: u8, start0: f64, len0: f64, t0: f64, view: (f64, f64) }

/// A cue's circle round a deck's rim, on screen: its radius (points), and how far out from the rim its centre is.
pub(super) const CUE_R: f64 = 12.0;
const CUE_OUT: f64 = 20.0;

impl Stage {
    /// The selected deck's cues as circles round its lower rim (screen point, cue, whether it is the loop now), while
    /// its sheet is up.
    pub(super) fn cue_spots(&self, w: &World, ci: usize) -> Vec<((f64, f64), usize, bool)> {
        if !matches!(&self.sheet, Some(s) if s.kind == SheetKind::Deck) { return Vec::new() }
        let c = &w.cogs[ci];
        let Some(d) = c.deck() else { return Vec::new() };
        if !self.is_sel(Sel::Cog(c.id)) || d.cues.is_empty() { return Vec::new() }
        let k = self.to_screen(w, c.x, c.y);
        let rr = c.radius() * w.s.zoom + CUE_OUT;
        // spaced by a circle and a half each, centred on the bottom
        let step = (CUE_R * 2.6 / rr).min(std::f64::consts::PI / 5.0);
        let n = d.cues.len() as f64;
        d.cues.iter().enumerate().map(|(i, q)| {
            let a = std::f64::consts::FRAC_PI_2 + (i as f64 - (n - 1.0) / 2.0) * step;
            let on = (q.0 - d.start).abs() < 1e-6 && (q.1 - d.len).abs() < 1e-6;
            ((k.0 + a.cos() * rr, k.1 + a.sin() * rr), i, on)
        }).collect()
    }
    pub fn open_deck(&mut self, w: &World) {
        let Some(Sel::Cog(c)) = self.sel else { return };
        if !w.cog(c).map_or(false, |c| c.is_deck()) { return }
        self.pop = None;
        self.pop_rect = None;
        self.sheet = Some(super::sheet::Sheet::new(SheetKind::Deck));
    }
    /// The deck sheet's height under its grab.
    pub(super) fn deck_sheet_h(&self) -> f64 { 640.0 }

    pub(super) fn show_deck(&mut self, ui: &mut egui::Ui, w: &mut World, top: f64, min: bool) {
        let Some(Sel::Cog(id)) = self.sel else { return };
        if min { return }
        let Some(ci) = w.cog_ix(id) else { return };
        let Some(mut d) = w.cogs[ci].deck() else { return };
        let lib = self.lib.clone();
        let area = Rect::from_min_max(self.scr((12.0, top + 28.0)), self.scr((self.cw - 12.0, self.ch - INTERACTION_H as f64 - self.safe_bot)));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let ui = &mut cui;
        let before = d.clone();
        let state = lib.state(&d.sample);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("deck {id}")).size(14.0).color(FG));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let s = if d.sample.is_empty() { "choose a sample".to_string() } else if state.is_empty() { d.sample.clone() } else { format!("{} · {state}", d.sample) };
                ui.label(RichText::new(s).size(12.0).color(if state == "missing" || state == "can't read" { BAD } else { DIM }));
            });
        });
        // the folder's files
        let mut load = None;
        egui::ScrollArea::vertical().id_salt("deck-files").max_height(112.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if lib.can_pick {
                    let label = match &lib.folder { Some(f) => format!("folder: {f}"), None => "choose samples folder".into() };
                    if ui.add(egui::Button::new(RichText::new(label).color(if lib.folder.is_some() { DIM } else { HOT })).min_size(vec2(0.0, 36.0))).clicked() {
                        self.out.push(StageOut::SampleFolder);
                    }
                }
                for f in &lib.files {
                    let on = *f == d.sample;
                    if ui.add(egui::Button::new(short(f, 22)).selected(on).min_size(vec2(0.0, 36.0))).clicked() && !on {
                        d.sample = f.clone();
                        d.start = 0.0;
                        load = Some(f.clone());
                        // snapping: the loop starts on the sample's first transient, once it is known
                        if d.snap { self.deck_autostart = Some((id, f.clone())) }
                    }
                }
                if lib.folder.is_some() && lib.files.is_empty() {
                    ui.label(RichText::new("no audio files in the folder").color(DIM));
                }
                if !lib.can_pick && lib.files.is_empty() {
                    ui.label(RichText::new("no samples folder here").color(DIM));
                }
            });
        });
        if let Some(f) = load {
            self.out.push(StageOut::LoadSample(f));
        }
        ui.add_space(6.0);
        let pk = lib.peaks.get(&d.sample).cloned();
        let secs = pk.as_ref().map_or(0.0, |p| p.secs);
        if let (Some((c, name)), Some(p)) = (&self.deck_autostart, &pk) {
            if *c == id && *name == d.sample {
                if let Some(&t) = p.onsets.first() { d.start = t.min((secs - d.len).max(0.0)) }
                self.deck_autostart = None;
            }
        }
        // the transient nearest t, when snapping (else t itself)
        let snap = |t: f64| if d.snap { pk.as_ref().and_then(|p| p.nearest_onset(t)).unwrap_or(t) } else { t };
        // the whole sample, the loop lit; then the loop close up, a loop's length each side
        let wd = ui.available_width();
        let (over, _) = ui.allocate_exact_size(vec2(wd, OVER_H), egui::Sense::hover());
        ui.add_space(6.0);
        let (detail, _) = ui.allocate_exact_size(vec2(wd, DETAIL_H), egui::Sense::hover());
        // a pinch (or ctrl + wheel) on the close-up zooms it about the fingers, and two fingers (or a sideways scroll)
        // slide it; a double tap, or "fit", gives back the loop with its length each side
        let zoom = self.deck_zoom.as_ref().filter(|z| z.0 == id && z.1 == d.sample).map(|z| (z.2, z.3));
        let base = zoom.unwrap_or_else(|| detail_view(&d, secs));
        if pk.is_some() && secs > 0.0 {
            let (zd, multi, scroll, hover, touches) = ui.input(|i| (i.zoom_delta(), i.multi_touch(), i.smooth_scroll_delta, i.pointer.hover_pos(), i.any_touches()));
            let pinch = multi.filter(|m| detail.contains(m.center_pos));
            if !touches { self.deck_pinch = false }
            let at = pinch.map(|m| m.center_pos).or(hover.filter(|q| detail.contains(*q)));
            let slide = pinch.map_or(if hover.map_or(false, |q| detail.contains(q)) { scroll.x } else { 0.0 }, |m| m.translation_delta.x);
            if let Some(q) = at.filter(|_| pinch.is_some() || (zd - 1.0).abs() > 1e-4 || slide != 0.0) {
                if pinch.is_some() && !self.deck_pinch {
                    // the second finger came: whatever the first began moving goes back
                    if let Some(g) = self.deck_drag.take() { d.start = g.start0; d.len = g.len0 }
                    self.deck_pinch = true;
                }
                let span = base.1 - base.0;
                let ns = (span / zd as f64).clamp(ZOOM_MIN, secs.max(ZOOM_MIN) * 1.2);
                let c = base.0 + ((q.x - detail.left()) / detail.width()) as f64 * span;
                let mut a = c - (c - base.0) * ns / span - slide as f64 / detail.width() as f64 * ns;
                a = a.clamp(-0.1 * ns, (secs - 0.9 * ns).max(-0.1 * ns));
                self.deck_zoom = Some((id, d.sample.clone(), a, a + ns));
                ui.ctx().request_repaint();
            }
        }
        let base = self.deck_zoom.as_ref().filter(|z| z.0 == id && z.1 == d.sample).map_or(base, |z| (z.2, z.3));
        let view = self.deck_view.filter(|_| self.deck_drag.is_some()).unwrap_or(base);
        self.deck_view = Some(view);
        let p = ui.painter().clone();
        let heads = if d.sample.is_empty() { Vec::new() } else { w.deck_playheads(ci) };
        if !heads.is_empty() { ui.ctx().request_repaint() }
        for (r, v) in [(over, (0.0, secs.max(1e-3))), (detail, view)] {
            p.rect_filled(r, 6.0, DEEP);
            let Some(pk) = &pk else {
                p.text(r.center(), Align2::CENTER_CENTER, if d.sample.is_empty() { "choose a sample above" } else { state }, FontId::proportional(12.0), DIM);
                break;
            };
            let tx = |t: f64| r.left() + ((t - v.0) / (v.1 - v.0)) as f32 * r.width();
            let (a, b) = (tx(d.start).max(r.left()), tx(d.start + d.len).min(r.right()));
            if b > a { p.rect_filled(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.bottom())), 0.0, alpha(HOT, 0.16)); }
            let n = r.width().max(1.0) as usize;
            // close up (a pixel finer than two of the overview's levels): the waveform itself, its lows and highs
            let close = r == detail && !pk.fine.is_empty() && (v.1 - v.0) / (n as f64) < 2.0 * secs / pk.bins.len().max(1) as f64;
            let mut was: Option<f32> = None;
            for i in 0..n {
                let (t0, t1) = (v.0 + (v.1 - v.0) * i as f64 / n as f64, v.0 + (v.1 - v.0) * (i + 1) as f64 / n as f64);
                let xx = r.left() + i as f32 + 0.5;
                let inside = t1 > d.start && t0 < d.start + d.len;
                let col = Stroke::new(1.0, if inside { READ } else { DIM });
                if close {
                    if t1 < 0.0 || t0 > secs { continue }
                    let (lo, hi) = pk.fine_range(t0, t1).unwrap_or((0.0, 0.0));
                    // joined to the column before, so a line drawn wider than its samples stays one line
                    let (lo, hi) = match was { Some(w) => (lo.min(w), hi.max(w)), None => (lo, hi) };
                    was = Some(pk.fine_range(t1 - 1e-9, t1).map_or(0.0, |(a, b)| 0.5 * (a + b)));
                    let k = r.height() * 0.46;
                    let (y0, y1) = (r.center().y - hi * k, r.center().y - lo * k);
                    p.line_segment([pos2(xx, y0.min(y1 - 1.0)), pos2(xx, y1)], col);
                } else {
                    let h = (pk.peak(t0, t1).min(1.0).sqrt() * r.height() * 0.46).max(0.5);
                    p.line_segment([pos2(xx, r.center().y - h), pos2(xx, r.center().y + h)], col);
                }
            }
            for (t, k) in [(d.start, 0), (d.start + d.len, 1)] {
                let xx = tx(t);
                if xx >= r.left() - 1.0 && xx <= r.right() + 1.0 {
                    p.line_segment([pos2(xx, r.top()), pos2(xx, r.bottom())], Stroke::new(2.0, HOT));
                    if r == detail { p.rect_filled(Rect::from_center_size(pos2(xx, if k == 0 { r.top() + 9.0 } else { r.bottom() - 9.0 }), vec2(12.0, 18.0)), 3.0, HOT); }
                }
            }
            // the transients: a tick each along the top
            let (va, vb) = v;
            for &t in pk.onsets.iter().filter(|t| **t >= va && **t <= vb) {
                let xx = tx(t);
                p.line_segment([pos2(xx, r.top()), pos2(xx, r.top() + if r == detail { 10.0 } else { 6.0 })], Stroke::new(1.0, if d.snap { HOT } else { DIM }));
            }
            // where each stylus is now
            for &t in &heads {
                let xx = tx(t);
                if xx >= r.left() && xx <= r.right() { p.line_segment([pos2(xx, r.top()), pos2(xx, r.bottom())], Stroke::new(2.0, FG)); }
            }
            if r == detail {
                p.text(r.left_top() + vec2(4.0, 2.0), Align2::LEFT_TOP, fmt_t(v.0), FontId::proportional(10.0), DIM);
                p.text(r.right_top() + vec2(-4.0, 2.0), Align2::RIGHT_TOP, fmt_t(v.1), FontId::proportional(10.0), DIM);
                if zoom.is_some() || self.deck_zoom.as_ref().map_or(false, |z| z.0 == id) {
                    p.text(pos2(r.center().x, r.top() + 2.0), Align2::CENTER_TOP, format!("{} shown · double-tap to fit", fmt_span(v.1 - v.0)), FontId::proportional(10.0), DIM);
                }
            }
        }
        // fingers on the strips
        if pk.is_some() {
            for (r, big) in [(over, true), (detail, false)] {
                let resp = ui.interact(r, ui.scope_id().with(("deck-strip", big)), if big { egui::Sense::drag() } else { egui::Sense::click_and_drag() });
                if !big && resp.double_clicked() { self.deck_zoom = None; self.deck_drag = None }
                // two fingers on the close-up zoom it: no marker moves under them
                if !big && self.deck_pinch { continue }
                let v = if big { (0.0, secs) } else { view };
                let tof = |x: f32| v.0 + ((x - r.left()) / r.width()) as f64 * (v.1 - v.0);
                if resp.drag_started() {
                    if let Some(q) = resp.interact_pointer_pos() {
                        let t = tof(q.x);
                        let grab = 18.0 / r.width() as f64 * (v.1 - v.0);
                        let what = if !big && (t - d.start).abs() < grab { 0 } else if !big && (t - d.start - d.len).abs() < grab { 1 } else { 2 };
                        // the whole sample: a press off the loop brings the loop there (snapping: starting on the
                        // transient nearest the press)
                        if big && (t < d.start || t > d.start + d.len) {
                            d.start = if d.snap { snap(t) } else { t - d.len / 2.0 }.clamp(0.0, (secs - d.len).max(0.0))
                        }
                        self.deck_drag = Some(DeckDrag { what, start0: d.start, len0: d.len, t0: t, view: v });
                        self.buzz(4);
                    }
                }
                if resp.dragged() {
                    if let (Some(g), Some(q)) = (self.deck_drag, resp.interact_pointer_pos()) {
                        let v = g.view;
                        let t = v.0 + ((q.x - r.left()) / r.width()) as f64 * (v.1 - v.0);
                        let dt = t - g.t0;
                        let end0 = g.start0 + g.len0;
                        match g.what {
                            0 => { d.start = snap(g.start0 + dt).clamp(0.0, end0 - 0.02); d.len = end0 - d.start }
                            1 => d.len = (g.len0 + dt).clamp(0.02, (secs - d.start).max(0.02)),
                            _ => d.start = snap(g.start0 + dt).clamp(0.0, (secs - d.len).max(0.0)),
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.deck_drag = None;
                }
            }
        }
        ui.add_space(6.0);
        // how fast the record plays: the loop's length against one turn of the disc
        let rpm = if w.cogs[ci].w != 0.0 { w.rpm(ci) } else { set_rpm(w, ci) };
        let turn = if rpm != 0.0 { 60.0 / rpm.abs() } else { 0.0 };
        ui.horizontal_wrapped(|ui| {
            for (hold, l) in [(false, "vinyl"), (true, "hold")] {
                if ui.add(egui::Button::new(l).selected(d.hold == hold).min_size(vec2(64.0, 36.0))).clicked() { d.hold = hold }
            }
            ui.add_space(8.0);
            if ui.add(egui::Button::new("flip").selected(d.flip).min_size(vec2(56.0, 36.0))).clicked() { d.flip = !d.flip }
            ui.add_space(8.0);
            if ui.add(egui::Button::new("snap").selected(d.snap).min_size(vec2(56.0, 36.0))).on_hover_text("the loop's start snaps to transients").clicked() {
                d.snap = !d.snap;
                // turned on: onto the transient nearest where it is
                if d.snap { if let Some(t) = pk.as_ref().and_then(|p| p.nearest_onset(d.start)) { d.start = t.min((secs - d.len).max(0.0)) } }
            }
            ui.add_space(8.0);
            if ui.add(egui::Button::new("key").selected(d.keylock).min_size(vec2(56.0, 36.0))).on_hover_text("keylock: the pitch stays put whatever the disc's speed").clicked() { d.keylock = !d.keylock }
            ui.add_space(8.0);
            if ui.add_enabled(turn > 0.0, egui::Button::new("loop = one turn").min_size(vec2(0.0, 36.0))).clicked() {
                d.len = if secs > 0.0 { turn.min(secs - d.start).max(0.02) } else { turn };
            }
        });
        // the rest scrolls on a short screen
        let mut cue_tap = None;
        egui::ScrollArea::vertical().id_salt("deck-rest").auto_shrink([false, false]).show(ui, |ui| {
        // cues: the loop saved, a chip each; a tap plays that loop from its start at once; held (or right-clicked), gone
        ui.horizontal_wrapped(|ui| {
            let have = d.cues.iter().any(|c| (c.0 - d.start).abs() < 1e-6 && (c.1 - d.len).abs() < 1e-6);
            if ui.add_enabled(!have && d.cues.len() < cogs_sim::deck::CUES && !d.sample.is_empty(), egui::Button::new(RichText::new("+ cue").color(HOT)).min_size(vec2(64.0, 36.0))).clicked() {
                d.cues.push((d.start, d.len));
            }
            let mut gone = None;
            for (k, c) in d.cues.iter().enumerate() {
                let on = (c.0 - d.start).abs() < 1e-6 && (c.1 - d.len).abs() < 1e-6;
                let r = ui.add(egui::Button::new(format!("{} · {}", k + 1, fmt_t(c.0))).selected(on).min_size(vec2(0.0, 36.0)));
                if r.long_touched() || r.secondary_clicked() { gone = Some(k) } else if r.clicked() { cue_tap = Some(k) }
            }
            if let Some(k) = gone { d.cues.remove(k); self.buzz(8); }
            if d.cues.is_empty() { ui.label(RichText::new("save the loop as a cue; hold one to remove it").size(11.0).color(DIM)); }
        });
        // the re-pitch: octaves and semitones, at once, keeping the disc's time
        ui.horizontal_wrapped(|ui| {
            for (label, v, lo, hi) in [("oct", &mut d.oct, -3.0, 3.0), ("semi", &mut d.semi, -12.0, 12.0)] {
                ui.label(RichText::new(label).color(DIM));
                if ui.add_enabled(*v > lo, egui::Button::new("−").min_size(vec2(40.0, 36.0))).clicked() { *v -= 1.0 }
                ui.add_sized([34.0, 36.0], egui::Label::new(RichText::new(format!("{:+}", *v as i32)).size(15.0).color(if *v != 0.0 { HOT } else { FG })));
                if ui.add_enabled(*v < hi, egui::Button::new("+").min_size(vec2(40.0, 36.0))).clicked() { *v += 1.0 }
                ui.add_space(8.0);
            }
            if ui.add_enabled(d.oct != 0.0 || d.semi != 0.0, egui::Button::new("0").min_size(vec2(40.0, 36.0))).clicked() { d.oct = 0.0; d.semi = 0.0 }
        });
        egui::Grid::new("deck-rows").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            let top = if secs > 0.0 { secs } else { 600.0 };
            ui.label("loop start s");
            ui.add(egui::Slider::new(&mut d.start, 0.0..=top).step_by(0.001).clamping(egui::SliderClamping::Edits));
            ui.end_row();
            // a nudge: the loop moved earlier or later by a little, its length kept
            ui.label(RichText::new("nudge").color(DIM));
            ui.horizontal(|ui| {
                for (label, dt) in [("−10 ms", -0.01), ("−1 ms", -0.001), ("+1 ms", 0.001), ("+10 ms", 0.01)] {
                    let to = (d.start + dt).clamp(0.0, if secs > 0.0 { (secs - d.len).max(0.0) } else { f64::MAX });
                    if ui.add_enabled((to - d.start).abs() > 1e-9, egui::Button::new(label).min_size(vec2(54.0, 34.0))).clicked() { d.start = to; self.buzz(3) }
                }
            });
            ui.end_row();
            ui.label("loop s");
            ui.add(egui::Slider::new(&mut d.len, 0.02..=top.min(60.0)).step_by(0.001).logarithmic(true).clamping(egui::SliderClamping::Edits));
            ui.end_row();
            // the end nudged: the loop's length by a little, its start kept
            ui.label(RichText::new("nudge end").color(DIM));
            ui.horizontal(|ui| {
                for (label, dt) in [("−10 ms", -0.01), ("−1 ms", -0.001), ("+1 ms", 0.001), ("+10 ms", 0.01)] {
                    let to = (d.len + dt).clamp(0.02, if secs > 0.0 { (secs - d.start).max(0.02) } else { f64::MAX });
                    if ui.add_enabled((to - d.len).abs() > 1e-9, egui::Button::new(label).min_size(vec2(54.0, 34.0))).clicked() { d.len = to; self.buzz(3) }
                }
            });
            ui.end_row();
            ui.label("level");
            ui.add(egui::Slider::new(&mut d.level, 0.0..=1.5).step_by(0.01));
            ui.end_row();
            ui.label("speed");
            ui.label(RichText::new(if turn > 0.0 { format!("×{:.2} · one turn {:.2} s", d.len / turn, turn) } else { "the disc is not turning".into() }).color(HOT));
            ui.end_row();
            // the DJ filter: left low-pass, right high-pass, the middle off
            let fname = if d.filter.abs() < 0.005 { "off".to_string() } else if d.filter < 0.0 { format!("low-pass {}", fmt_hz(20000.0 * (80f64 / 20000.0).powf(-d.filter))) } else { format!("high-pass {}", fmt_hz(20.0 * (10000f64 / 20.0).powf(d.filter))) };
            ui.label("filter");
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(&mut d.filter, -1.0..=1.0).step_by(0.005).show_value(false));
                if ui.add_enabled(d.filter != 0.0, egui::Button::new("off").min_size(vec2(40.0, 30.0))).clicked() { d.filter = 0.0 }
                ui.label(RichText::new(fname).size(12.0).color(if d.filter != 0.0 { HOT } else { DIM }));
            });
            ui.end_row();
            ui.label("resonance");
            ui.add(egui::Slider::new(&mut d.res, 0.0..=1.0).step_by(0.01));
            ui.end_row();
            // the isolator: each band's level, and its kill
            for (i, name) in ["low", "mid", "high"].into_iter().enumerate() {
                ui.label(format!("eq {name}"));
                ui.horizontal(|ui| {
                    ui.add_enabled(!d.kill[i], egui::Slider::new(&mut d.eq[i], cogs_sim::deck::EQ_MIN..=cogs_sim::deck::EQ_MAX).step_by(0.5).suffix(" dB"));
                    if ui.add(egui::Button::new(RichText::new("kill").color(if d.kill[i] { BAD } else { FG })).selected(d.kill[i]).min_size(vec2(48.0, 30.0))).clicked() { d.kill[i] = !d.kill[i] }
                    if ui.add_enabled(d.eq[i] != 0.0, egui::Button::new("0").min_size(vec2(30.0, 30.0))).clicked() { d.eq[i] = 0.0 }
                });
                ui.end_row();
            }
        });
        });
        if d != before {
            d.start = d.start.max(0.0);
            d.len = d.len.max(0.02);
            w.cogs[ci].set_deck(&d);
            self.changed(w, false);
        }
        if let Some(k) = cue_tap {
            if w.deck_cue(ci, k) { self.buzz(6); self.changed(w, false) }
        }
    }
}
/// The close-up's span: the loop with a loop's length (at least a second) each side, inside the sample.
fn detail_view(d: &Deck, secs: f64) -> (f64, f64) {
    let pad = d.len.max(0.5);
    let (a, b) = ((d.start - pad).max(0.0), (d.start + d.len + pad).min(secs.max(d.start + d.len)));
    if b - a < 1e-3 { (0.0, 1.0) } else { (a, b) }
}
/// The close-up's narrowest: a couple of milliseconds across the strip (a sample or so a point).
const ZOOM_MIN: f64 = 0.002;
fn fmt_span(s: f64) -> String { if s < 1.0 { format!("{:.1} ms", s * 1000.0) } else { fmt_t(s) } }
fn fmt_hz(f: f64) -> String { if f >= 1000.0 { format!("{:.1} kHz", f / 1000.0) } else { format!("{:.0} Hz", f) } }
fn fmt_t(t: f64) -> String {
    if t >= 60.0 { format!("{}:{:05.2}", (t / 60.0) as u32, t % 60.0) } else { format!("{t:.2} s") }
}
