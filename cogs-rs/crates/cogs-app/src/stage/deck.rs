//! Turntables on the stage: a deck disc's face (its loop's waveform round the record, the label, the stylus line), the
//! samples folder as the stage knows it, and the deck sheet: the folder's files to choose from, the loop picked on the
//! sample's waveform (the whole sample above, the loop close up below, its ends dragged), vinyl or hold, flip, level.

use super::pen::*;
use crate::wave_ui::{card, knob_face, KnobFace, KNOB_FINE, KNOB_H, KNOB_TRAVEL, KNOB_W};
use super::sheet::SheetKind;
use super::*;
use cogs_sim::{Cog, CueMods, Deck};
use egui::{vec2, Align2, Color32, FontId, Pos2, RichText, Stroke};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A sample's loudness over time, for drawing: the peak of each of `bins` equal spans.
#[derive(Clone, Debug)]
pub struct Peaks { pub secs: f64, pub bins: Arc<Vec<f32>>, /** where its transients start (seconds) */ pub onsets: Arc<Vec<f64>>,
    /// the waveform close up, for a zoomed strip: the mid's lowest and highest (signed, of i16::MAX) in each stretch of
    /// `fine_dt` seconds (a few samples)
    pub fine: Arc<Vec<[i16; 2]>>, pub fine_dt: f64,
    /// 4x decimated min/max mip pyramid over `fine` for O(log n) exact `fine_range` queries.
    pub fine_mips: Arc<Vec<Vec<[i16; 2]>>> }

/// Build a 4x min/max mip pyramid over `fine` (each level packs 4 bins of the level below).
pub fn build_fine_mips(fine: &[[i16; 2]]) -> Vec<Vec<[i16; 2]>> {
    let mut mips: Vec<Vec<[i16; 2]>> = Vec::new();
    let mut prev: &[[i16; 2]] = fine;
    while prev.len() > 8 {
        let mut next = Vec::with_capacity(prev.len().div_ceil(4));
        for ch in prev.chunks(4) {
            let (mut lo, mut hi) = (i16::MAX, i16::MIN);
            for m in ch {
                lo = lo.min(m[0]);
                hi = hi.max(m[1]);
            }
            next.push([lo, hi]);
        }
        mips.push(next);
        prev = mips.last().unwrap();
    }
    mips
}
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
        let fine_mips = Arc::new(build_fine_mips(&fine));
        Peaks { secs: s.secs(), bins: Arc::new(bins), onsets: Arc::new(ons.iter().map(|o| (o.t - cogs_dsp::onset::LEAD).max(0.0)).collect()),
            fine: Arc::new(fine), fine_dt, fine_mips }
    }
    /// The transient nearest t (seconds), if the sample has any.
    pub fn nearest_onset(&self, t: f64) -> Option<f64> {
        self.onsets.iter().copied().min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    }
    /// The transient nearest t if it is within `tol` seconds (a magnet), else t.
    pub fn magnet(&self, t: f64, tol: f64) -> f64 { self.nearest_onset(t).filter(|o| (o - t).abs() <= tol).unwrap_or(t) }
    /// The first transient after t (by more than a millisecond), or the last before it.
    pub fn onset_after(&self, t: f64) -> Option<f64> { self.onsets.iter().copied().filter(|o| *o > t + 1e-3).min_by(|a, b| a.total_cmp(b)) }
    pub fn onset_before(&self, t: f64) -> Option<f64> { self.onsets.iter().copied().filter(|o| *o < t - 1e-3).max_by(|a, b| a.total_cmp(b)) }
    /// The peak between two times in seconds (0 outside the sample).
    /// The waveform's lowest and highest (-1 .. 1) from t0 to t1, close up; None without the fine levels.
    /// Exact min/max over inclusive bin range `[a, b]` using the 4x mip pyramid.
    fn fine_range_idx(&self, a: usize, b: usize) -> (i16, i16) {
        let mut lo = i16::MAX;
        let mut hi = i16::MIN;
        let mut l = a;
        let mut r = b + 1; // half-open [l, r)
        let mut slice: &[[i16; 2]] = &self.fine;
        let mut lvl = 0usize;
        loop {
            if r - l <= 8 || lvl >= self.fine_mips.len() {
                for m in &slice[l..r] {
                    lo = lo.min(m[0]);
                    hi = hi.max(m[1]);
                }
                return (lo, hi);
            }
            while (l & 3) != 0 && l < r {
                let m = slice[l];
                lo = lo.min(m[0]);
                hi = hi.max(m[1]);
                l += 1;
            }
            while (r & 3) != 0 && l < r {
                r -= 1;
                let m = slice[r];
                lo = lo.min(m[0]);
                hi = hi.max(m[1]);
            }
            if l >= r {
                return (lo, hi);
            }
            l >>= 2;
            r >>= 2;
            slice = &self.fine_mips[lvl];
            lvl += 1;
        }
    }
    pub fn fine_range(&self, t0: f64, t1: f64) -> Option<(f32, f32)> {
        let k = self.fine.len();
        if k == 0 { return None }
        let a = (t0 / self.fine_dt).floor().max(0.0) as usize;
        let b = ((t1 / self.fine_dt).floor().max(0.0) as usize).max(a);
        if a >= k { return Some((0.0, 0.0)) }
        let (lo, hi) = self.fine_range_idx(a, b.min(k - 1));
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
    pen.annulus(x, y, r0, r1, pal().deep);
    for k in 0..4 {
        pen.circle(x, y, r0 + (r1 - r0) * (0.2 + 0.2 * k as f64), 1.0, pal().faint);
    }
    let dir = if d.flip { -1.0 } else { 1.0 };
    let peaks = lib.and_then(|l| l.peaks.get(&d.sample));
    let (mid, half) = (r * GROOVE, (r1 - r0) / 2.0 * 0.95);
    // the loop round the record: the point at angle th - dir * u * TAU is u of the way through the loop
    let n = ((TAU * r / px / 2.5) as usize).clamp(48, 360);
    let icon = lib.is_none();
    // rolled: the loop's first 1/roll, roll times round
    let (rn, sl) = (d.roll_n(), d.heard_len());
    if peaks.is_some() || icon {
        for k in 0..n {
            let (u0, u1) = (k as f64 / n as f64, (k + 1) as f64 / n as f64);
            let a = th - dir * (u0 + u1) / 2.0 * TAU;
            let p = match peaks {
                Some(pk) => {
                    let (v0, v1) = (u0 * rn, u1 * rn);
                    let f = v0 - v0.floor();
                    pk.peak(d.start + f * sl, d.start + (f + (v1 - v0)).min(1.0) * sl) as f64
                }
                None => 0.25 + 0.6 * ((k as f64 * 0.7).sin() * (k as f64 * 0.13).cos()).abs(),
            };
            let h = (p.min(1.0).sqrt() * half).max(0.6 * px);
            let (ca, sa) = (a.cos(), a.sin());
            pen.line(x + ca * (mid - h), y + sa * (mid - h), x + ca * (mid + h), y + sa * (mid + h), 1.0, if icon { pal().dim } else { pal().read });
        }
        // the loop's seam; rolled, each repeat's too, thinner
        pen.line(x + th.cos() * r0, y + th.sin() * r0, x + th.cos() * r1, y + th.sin() * r1, 1.5, pal().hot);
        if rn > 1.0 && peaks.is_some() {
            for k in 1..rn as usize {
                let a = th - dir * k as f64 / rn * TAU;
                pen.line(x + a.cos() * r0, y + a.sin() * r0, x + a.cos() * r1, y + a.sin() * r1, 0.75, alpha(pal().hot, 0.7));
            }
        }
    }
    pen.fill(x, y, r0 * 0.92, if peaks.is_some() || icon { pal().purple } else { pal().raise });
    if let Some(l) = lib {
        let s = l.state(&d.sample);
        let size = (r0 * 0.32 / px).clamp(0.0, 13.0) as f32;
        if size >= 6.0 {
            let name = if d.sample.is_empty() { String::new() } else { short(&d.sample, 14) };
            let ink = if s.is_empty() { pal().ink } else { pal().dim };
            if !name.is_empty() { pen.text(x, y - r0 * 0.12, &name, size, ink, Align2::CENTER_CENTER) }
            if !s.is_empty() { pen.text(x, y + r0 * if name.is_empty() { 0.0 } else { 0.28 }, s, size * 0.85, if s == "missing" || s == "can't read" { pal().bad } else { pal().fg }, Align2::CENTER_CENTER) }
        }
    }
}
/// How far out past the rim a stylus's pivot sits, in screen points; its knob's radius.
const PIVOT_OUT: f64 = 2.0;
const PIVOT_R: f64 = 5.0;
/// Stylus k of n's shade: the readers' colour when it is alone, else one each, apart.
pub fn stylus_shade(k: usize, n: usize) -> Color32 {
    if n <= 1 { return pal().read }
    [pal().read, pal().blue, pal().green, pal().purple, pal().sel, pal().caption][k % 6]
}
/// A deck's styluses, over its face: each a tonearm, its pivot on the rim, its arm in along the radius to the
/// headshell, the needle on the groove the record is read at. They stay where they are as the record turns.
pub fn draw_styluses(pen: &Pen, c: &Cog, x: f64, y: f64) {
    let Some(d) = c.deck() else { return };
    let px = pen.px();
    let r = c.radius();
    let n = d.styluses.len();
    let (g, piv) = (r * GROOVE, r + PIVOT_OUT * px);
    for (k, &a) in d.styluses.iter().enumerate() {
        let col = stylus_shade(k, n);
        let (ca, sa) = (a.cos(), a.sin());
        let at = |rr: f64| (x + ca * rr, y + sa * rr);
        // a shadow under the arm, so it reads over the waveform
        let (h0, h1, p0) = (at(g - 3.0 * px), at(g + 9.0 * px), at(piv));
        pen.line(h1.0, h1.1, p0.0, p0.1, 4.0, alpha(pal().deep, 0.8));
        pen.line(h1.0, h1.1, p0.0, p0.1, 1.75, col);
        // the headshell: a short bar on the groove's line, the needle a dot at its tip
        pen.line(h0.0, h0.1, h1.0, h1.1, 6.5, alpha(pal().deep, 0.8));
        pen.line(h0.0, h0.1, h1.0, h1.1, 4.5, col);
        let nd = at(g);
        pen.fill(nd.0, nd.1, 1.6 * px, pal().fg);
        // the pivot: a knob on the rim, the stylus's grip
        pen.fill(p0.0, p0.1, PIVOT_R * px, pal().raise);
        pen.circle(p0.0, p0.1, PIVOT_R * px, 1.5, col);
        if n > 1 && r / px >= 40.0 {
            let t = at(piv + 12.0 * px);
            pen.text(t.0, t.1, &format!("{}", k + 1), 10.0, col, Align2::CENTER_CENTER);
        }
    }
}
fn short(s: &str, n: usize) -> String {
    let stem = s.rsplit_once('.').map_or(s, |(a, _)| a);
    if stem.chars().count() <= n { stem.into() } else { stem.chars().take(n - 1).collect::<String>() + "…" }
}

/// The sheet's strips: the whole sample, and the loop close up.
const OVER_H: f32 = 40.0;
const DETAIL_H: f32 = 104.0;

/// What a finger on a strip is doing: moving the loop's start, its end, or the whole loop; from where.
#[derive(Clone, Copy, Debug)]
pub struct DeckDrag { what: u8, start0: f64, len0: f64, t0: f64, view: (f64, f64), /** on the close-up (it holds still) */ close: bool }

/// A cue's circle round a deck's rim, on screen: its radius (points), and how far out from the rim its centre is.
pub(super) const CUE_R: f64 = 12.0;
pub(super) const CUE_OUT: f64 = 20.0;

impl Stage {
    /// Stylus k of deck c on screen: its needle and its pivot, in stage points.
    pub(super) fn stylus_arm(&self, w: &World, c: &Cog, k: usize) -> Option<((f64, f64), (f64, f64))> {
        let a = *c.deck()?.styluses.get(k)?;
        let (o, rr) = (self.to_screen(w, c.x, c.y), c.radius() * w.s.zoom);
        let at = |d: f64| (o.0 + a.cos() * d, o.1 + a.sin() * d);
        Some((at(rr * GROOVE), at(rr + PIVOT_OUT)))
    }
    /// The stylus under s, if any (its deck and its place in the deck's list): the pivot's knob or along the arm.
    pub(super) fn stylus_at(&self, w: &World, s: (f64, f64)) -> Option<(u32, usize)> {
        let mut best: Option<(f64, (u32, usize))> = None;
        for c in w.cogs.iter().filter(|c| c.is_deck()) {
            let n = c.deck().map_or(0, |d| d.styluses.len());
            for k in 0..n {
                let Some((nd, piv)) = self.stylus_arm(w, c, k) else { continue };
                let dd = dist(s, piv).min(super::seg_dist(s, nd.0, nd.1, piv.0, piv.1) + 6.0);
                if dd <= 18.0 && best.map_or(true, |b| dd < b.0) { best = Some((dd, (c.id, k))) }
            }
        }
        best.map(|b| b.1)
    }
    /// The selected deck's cues as circles round its lower rim (screen point, cue, whether it is the loop now), while
    /// its sheet is up.
    pub(super) fn cue_spots(&self, w: &World, ci: usize) -> Vec<((f64, f64), usize, bool)> {
        if !matches!(&self.sheet, Some(s) if s.kind == SheetKind::Deck) { return Vec::new() }
        let c = &w.cogs[ci];
        let Some(d) = c.deck() else { return Vec::new() };
        let set: Vec<(usize, (f64, f64))> = d.cues.iter().enumerate().filter_map(|(k, q)| Some((k, (*q)?))).collect();
        if !self.is_sel(Sel::Cog(c.id)) || set.is_empty() { return Vec::new() }
        let k = self.to_screen(w, c.x, c.y);
        let rr = c.radius() * w.s.zoom + CUE_OUT;
        // spaced by a circle and a half each, centred on the bottom
        let step = (CUE_R * 2.6 / rr).min(std::f64::consts::PI / 5.0);
        let n = set.len() as f64;
        set.iter().enumerate().map(|(i, &(pad, q))| {
            // the first on the left (each says its pad)
            let a = std::f64::consts::FRAC_PI_2 - (i as f64 - (n - 1.0) / 2.0) * step;
            let on = is_cue(&d, &q);
            ((k.0 + a.cos() * rr, k.1 + a.sin() * rr), pad, on)
        }).collect()
    }
    pub fn open_deck(&mut self, w: &World) {
        let Some(Sel::Cog(c)) = self.sel else { return };
        if !w.cog(c).map_or(false, |c| c.is_deck()) { return }
        self.pop = None;
        self.pop_rect = None;
        self.sheet = Some(super::sheet::Sheet::new(SheetKind::Deck));
        self.deck_del = false;
        self.deck_cue_edit = None;
        // no sample yet: straight to the files, raised
        if w.cog(c).and_then(|c| c.deck()).map_or(false, |d| d.sample.is_empty()) {
            self.deck_tab = 2;
            if let Some(sh) = &mut self.sheet { sh.tall = true }
        }
    }
    /// The deck sheet's height under its grab: low, the header, the strips, the play card and the tab bar, the disc
    /// framed above; raised (a tab tapped, the grab pulled up), the tab's page under them too.
    pub(super) fn deck_sheet_h(&self, tall: bool) -> f64 { self.deck_low_h + if tall { self.deck_page_h + 6.0 } else { 0.0 } }

    pub(super) fn show_deck(&mut self, ui: &mut egui::Ui, w: &mut World, top: f64, min: bool) {
        let Some(Sel::Cog(id)) = self.sel else { return };
        if min { return }
        let Some(ci) = w.cog_ix(id) else { return };
        let Some(mut d) = w.cogs[ci].deck() else { return };
        let lib = self.lib.clone();
        let area = Rect::from_min_max(self.scr((12.0, top + 26.0)), self.scr((self.cw - 12.0, self.ch - self.safe_bot)));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let ui = &mut cui;
        deck_style(ui);
        let before = d.clone();
        // the cue whose own settings the knobs set now, while it is still a cue on this deck
        if self.deck_cue_edit.map_or(false, |(i, k)| i != id || d.cues.get(k).copied().flatten().is_none()) { self.deck_cue_edit = None }
        let ek = self.deck_cue_edit.map(|e| e.1);
        let mods_before = ek.map(|k| d.cue_mods(k)).unwrap_or_default();
        let mut m = mods_before;
        // the playing cue's own settings, which the knobs mark when they are not setting a cue
        let live = if ek.is_none() { d.live_mods() } else { Default::default() };
        // what to flash in the header's status line (else it is worked out from what changed)
        let mut say: Option<String> = None;
        let state = lib.state(&d.sample);
        // a file chosen (the header's arrows, the files tab): its loop from the start, or from its first transient
        let mut choose: Option<String> = None;
        let cur = lib.files.iter().position(|f| *f == d.sample);
        let nf = lib.files.len();
        // how fast the record plays: the loop's length against one turn of the disc, and the way it reads
        let rpm_now = w.rpm(ci);
        let rpm = if w.cogs[ci].w != 0.0 { rpm_now } else { set_rpm(w, ci) };
        let turn = if rpm != 0.0 { 60.0 / rpm.abs() } else { 0.0 };
        let dir = if d.flip { -1.0 } else { 1.0 };
        let rate = d.len * rpm_now / 60.0 * dir;

        // ---------- the header: the sample, stepped through the folder, in one pill; the close button well apart ----------
        let now_t = ui.input(|i| i.time);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (cw, gap, h) = (40.0, 14.0, 46.0);
            let (pill, _) = ui.allocate_exact_size(vec2((ui.available_width() - cw - gap).max(120.0), h), egui::Sense::hover());
            let p = ui.painter().clone();
            p.rect_filled(pill, 12.0, pal().raise);
            let aw = 44.0;
            let (lr, rr) = (Rect::from_min_size(pill.min, vec2(aw, h)), Rect::from_min_size(pos2(pill.right() - aw, pill.top()), vec2(aw, h)));
            let mid = Rect::from_min_max(pos2(lr.right(), pill.top()), pos2(rr.left(), pill.bottom()));
            for (r, back) in [(lr, true), (rr, false)] {
                let resp = ui.interact(r, ui.scope_id().with(("deck-step", back)), if nf > 0 { egui::Sense::click() } else { egui::Sense::hover() });
                if resp.is_pointer_button_down_on() { p.rect_filled(r.shrink(3.0), 9.0, pal().raise2); }
                let (c, sg) = (r.center(), if back { -1.0 } else { 1.0 });
                p.add(egui::Shape::convex_polygon(vec![c + vec2(6.0 * sg, 0.0), c + vec2(-5.0 * sg, -7.0), c + vec2(-5.0 * sg, 7.0)], if nf > 0 { pal().fg } else { pal().line }, Stroke::NONE));
                if resp.clicked() {
                    choose = Some(lib.files[if back { cur.map_or(nf - 1, |i| (i + nf - 1) % nf) } else { cur.map_or(0, |i| (i + 1) % nf) }].clone());
                }
            }
            // between them a hairline each side, so the arrows read as the pill's ends
            for x in [lr.right(), rr.left()] { p.line_segment([pos2(x, pill.top() + 10.0), pos2(x, pill.bottom() - 10.0)], Stroke::new(1.0, pal().line)); }
            let resp = ui.interact(mid, ui.scope_id().with("deck-name"), egui::Sense::click());
            if resp.clicked() { self.deck_tab = 2; self.deck_tab_set = true; if let Some(sh) = &mut self.sheet { sh.tall = true } }
            let wd = mid.width();
            let name = if d.sample.is_empty() { "choose a sample".to_string() } else { short(&d.sample, 40) };
            let galley = p.layout(name, FontId::proportional(16.0), if d.sample.is_empty() { pal().accent } else { pal().fg }, wd - 24.0);
            let gw = galley.size().x;
            p.galley(pos2(mid.center().x - gw / 2.0 - 6.0, mid.top() + 3.0), galley, pal().fg);
            // a small chevron: the name opens the folder's files
            let v = pos2(mid.center().x + gw / 2.0 + 4.0, mid.top() + 13.0);
            p.add(egui::Shape::line(vec![v + vec2(-4.0, -2.0), v + vec2(0.0, 2.0), v + vec2(4.0, -2.0)], Stroke::new(1.5, if resp.is_pointer_button_down_on() { pal().accent } else { pal().caption })));
            // the status line: what was just changed, for a moment; else how the deck plays
            let bad = state == "missing" || state == "can't read";
            let flash = self.deck_say.as_ref().filter(|x| now_t < x.1).map(|x| x.0.clone());
            if flash.is_some() { ui.ctx().request_repaint() }
            let (cap, col) = match flash {
                Some(t) => (t, pal().accent),
                None => {
                    let play = if rate.abs() < 1e-3 { if d.hold { "holding" } else { "stopped" } } else if rate < 0.0 { "backwards" } else { "playing" };
                    let speed = if rate.abs() < 1e-3 { String::new() } else { format!(" · ×{:.2}", rate.abs()) };
                    let roll = if d.roll_n() > 1.0 { format!(" · roll {}", roll_name(d.roll_n())) } else { String::new() };
                    if d.sample.is_empty() { (format!("deck {id} · no sample"), pal().caption) }
                    else if !state.is_empty() { (state.to_string(), if bad { pal().bad } else { pal().caption }) }
                    else { (format!("{}{speed} · {play}{roll}", fmt_span(d.len)), pal().caption) }
                }
            };
            let g = p.layout_no_wrap(cap, FontId::proportional(10.5), col);
            let g = if g.size().x > wd - 8.0 { p.layout(g.job.text.clone(), FontId::proportional(10.5), col, wd - 8.0) } else { g };
            p.galley(pos2(mid.center().x - g.size().x / 2.0, mid.bottom() - 8.0 - g.size().y / 2.0), g, col);
            // close: quiet, apart
            ui.add_space(gap);
            let (r, resp) = ui.allocate_exact_size(vec2(cw, h), egui::Sense::click());
            if resp.is_pointer_button_down_on() { p.rect_filled(r, 10.0, pal().raise); }
            let (c, st) = (r.center(), Stroke::new(2.0, pal().caption));
            p.line_segment([c + vec2(-7.0, -7.0), c + vec2(7.0, 7.0)], st);
            p.line_segment([c + vec2(-7.0, 7.0), c + vec2(7.0, -7.0)], st);
            if resp.clicked() { self.deck_close = true }
        });
        ui.add_space(4.0);
        let pk = lib.peaks.get(&d.sample).cloned();
        let secs = pk.as_ref().map_or(0.0, |p| p.secs);
        if let (Some((c, name)), Some(p)) = (&self.deck_autostart, &pk) {
            if *c == id && *name == d.sample {
                if let Some(&t) = p.onsets.first() { d.start = t.min((secs - d.len).max(0.0)) }
                self.deck_autostart = None;
            }
        }
        // the transient nearest t, when snapping (else t itself)
        // snapping: a transient within SNAP_PT of t, on the strip at hand (span seconds across wd points), takes it
        let snap = |t: f64, span: f64, wd: f32| if d.snap { pk.as_ref().map_or(t, |p| p.magnet(t, SNAP_PT as f64 / wd.max(1.0) as f64 * span)) } else { t };

        // ---------- the hero: the whole sample, the loop lit; then the loop close up ----------
        let wd = ui.available_width();
        let (over, _) = ui.allocate_exact_size(vec2(wd, OVER_H), egui::Sense::hover());
        ui.add_space(6.0);
        let (detail, _) = ui.allocate_exact_size(vec2(wd, DETAIL_H), egui::Sense::hover());
        // the close-up follows the loop: the loop and a little each side, gliding there whenever the loop moves or
        // changes length. A pinch (or ctrl + wheel) zooms it about the fingers and two fingers (or a sideways scroll)
        // slide it, to look around: that lasts till the loop changes, or a moment after the fingers lift; a double
        // tap goes back at once
        let now = ui.input(|i| i.time);
        let touching = ui.input(|i| i.any_touches());
        if self.deck_zoom.as_ref().map_or(false, |z| z.0 != id || z.1 != d.sample || (self.deck_zoom_loop.0 - d.start).abs() > 1e-9 || (self.deck_zoom_loop.1 - d.len).abs() > 1e-9
            || (!touching && !self.deck_pinch && now > self.deck_zoom_until)) {
            self.deck_zoom = None;
        }
        let shown = self.deck_shown.as_ref().filter(|z| z.0 == id && z.1 == d.sample).map(|z| (z.2, z.3));
        let base = shown.or(self.deck_zoom.as_ref().map(|z| (z.2, z.3))).unwrap_or_else(|| detail_view(&d, secs));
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
                self.deck_zoom_loop = (d.start, d.len);
                self.deck_shown = Some((id, d.sample.clone(), a, a + ns));
                ui.ctx().request_repaint();
            }
            if self.deck_zoom.is_some() && (self.deck_pinch || pinch.is_some()) { self.deck_zoom_until = now + ZOOM_HOLD }
        }
        let zoomed = self.deck_zoom.is_some();
        // glide from what was drawn to where it should be (a hand's zoom, else the loop)
        let goal = self.deck_zoom.as_ref().map_or_else(|| detail_view(&d, secs), |z| (z.2, z.3));
        let glide = match shown {
            Some(s) => {
                let k = 1.0 - (-(ui.input(|i| i.stable_dt).min(0.1) as f64) / GLIDE).exp();
                let g = (s.0 + (goal.0 - s.0) * k, s.1 + (goal.1 - s.1) * k);
                if ((g.0 - goal.0).abs() + (g.1 - goal.1).abs()) < 1e-4 * (goal.1 - goal.0) { goal } else { ui.ctx().request_repaint(); g }
            }
            None => goal,
        };
        // a finger moving a handle on the close-up holds it still under the finger
        let held = self.deck_drag.filter(|g| g.close).map(|g| g.view);
        let view = held.unwrap_or(glide);
        self.deck_shown = Some((id, d.sample.clone(), view.0, view.1));
        self.deck_view = Some(view);
        let p = ui.painter().clone();
        let heads = if d.sample.is_empty() { Vec::new() } else { w.deck_playheads(ci) };
        if !heads.is_empty() { ui.ctx().request_repaint() }
        for (r, v) in [(over, (0.0, secs.max(1e-3))), (detail, view)] {
            p.rect_filled(r, 8.0, pal().deep);
            let Some(pk) = &pk else {
                if r == detail { p.text(r.center(), Align2::CENTER_CENTER, if d.sample.is_empty() { "choose a sample: tap the name, or the files tab" } else { state }, FontId::proportional(12.0), pal().dim); }
                continue;
            };
            let tx = |t: f64| r.left() + ((t - v.0) / (v.1 - v.0)) as f32 * r.width();
            let (a, b) = (tx(d.start).max(r.left()), tx(d.start + d.len).min(r.right()));
            if b > a { p.rect_filled(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.bottom())), 0.0, alpha(pal().accent, 0.14)); }
            // rolled: the slice heard, more strongly
            if d.roll_n() > 1.0 {
                let b = tx(d.start + d.heard_len()).min(r.right());
                if b > a { p.rect_filled(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.bottom())), 0.0, alpha(pal().accent, 0.22)); }
            }
            let n = r.width().max(1.0) as usize;
            // close up (a pixel finer than two of the overview's levels): the waveform itself, its lows and highs
            let close = r == detail && !pk.fine.is_empty() && (v.1 - v.0) / (n as f64) < 2.0 * secs / pk.bins.len().max(1) as f64;
            let mut was: Option<f32> = None;
            let (col_in, col_out) = (pal().read, pal().dim);
            let mut mesh = egui::epaint::Mesh::default();
            mesh.vertices.reserve(n * 4);
            mesh.indices.reserve(n * 6);
            for i in 0..n {
                let (t0, t1) = (v.0 + (v.1 - v.0) * i as f64 / n as f64, v.0 + (v.1 - v.0) * (i + 1) as f64 / n as f64);
                let xx = r.left() + i as f32 + 0.5;
                let inside = t1 > d.start && t0 < d.start + d.len;
                let col = if inside { col_in } else { col_out };
                let (ya, yb) = if close {
                    if t1 < 0.0 || t0 > secs { continue }
                    let (lo, hi) = pk.fine_range(t0, t1).unwrap_or((0.0, 0.0));
                    // joined to the column before, so a line drawn wider than its samples stays one line
                    let (lo, hi) = match was { Some(w) => (lo.min(w), hi.max(w)), None => (lo, hi) };
                    was = Some(pk.fine_range(t1 - 1e-9, t1).map_or(0.0, |(a, b)| 0.5 * (a + b)));
                    let k = r.height() * 0.42;
                    let (y0, y1) = (r.center().y - hi * k, r.center().y - lo * k);
                    (y0.min(y1 - 1.0), y1)
                } else {
                    let h = (pk.peak(t0, t1).min(1.0).sqrt() * r.height() * 0.42).max(0.5);
                    (r.center().y - h, r.center().y + h)
                };
                let (x0, x1) = (xx - 0.5, xx + 0.5);
                let base = mesh.vertices.len() as u32;
                mesh.colored_vertex(pos2(x0, ya), col);
                mesh.colored_vertex(pos2(x1, ya), col);
                mesh.colored_vertex(pos2(x1, yb), col);
                mesh.colored_vertex(pos2(x0, yb), col);
                mesh.add_triangle(base, base + 1, base + 2);
                mesh.add_triangle(base, base + 2, base + 3);
            }
            if !mesh.is_empty() {
                p.add(egui::Shape::mesh(mesh));
            }
            // the transients: a tick each along the top
            let (va, vb) = v;
            for &t in pk.onsets.iter().filter(|t| **t >= va && **t <= vb) {
                let xx = tx(t);
                p.line_segment([pos2(xx, r.top() + 1.0), pos2(xx, r.top() + if r == detail { 8.0 } else { 5.0 })], Stroke::new(1.0, if d.snap { alpha(pal().accent, 0.8) } else { pal().dim }));
            }
            // the cues: a numbered flag at each one's start, along the bottom
            for (k, q) in d.cues.iter().enumerate().filter_map(|(k, q)| Some((k, q.as_ref()?))) {
                let xx = tx(q.0);
                if xx < r.left() - 1.0 || xx > r.right() { continue }
                let on = is_cue(&d, q);
                p.line_segment([pos2(xx, r.bottom() - 14.0), pos2(xx, r.bottom())], Stroke::new(1.0, if on { pal().accent } else { pal().caption }));
                let f = Rect::from_min_size(pos2(xx, r.bottom() - 14.0), vec2(12.0, 11.0));
                p.rect_filled(f, egui::CornerRadius { nw: 0, ne: 3, sw: 0, se: 3 }, if on { pal().accent } else { pal().raise });
                p.text(f.center(), Align2::CENTER_CENTER, format!("{}", k + 1), FontId::proportional(9.0), if on { pal().ink } else { pal().fg });
            }
            // the loop's ends: a line each, and on the close-up a fat handle to hold (the start's at the top, the
            // end's at the bottom, so two close ones can both be taken)
            // the one the nudges move is lit, the other quieter
            for (t, k) in [(d.start, 0u8), (d.start + d.len, 1u8)] {
                let xx = tx(t);
                let sel = self.deck_end == k;
                if xx >= r.left() - 1.0 && xx <= r.right() + 1.0 {
                    p.line_segment([pos2(xx, r.top()), pos2(xx, r.bottom())], Stroke::new(if sel { 2.5 } else { 1.5 }, if sel { pal().accent } else { alpha(pal().accent, 0.7) }));
                    let (hw, hh) = if r == detail { (18.0, 26.0) } else { (9.0, 14.0) };
                    let (hy, hx) = (if k == 0 { r.top() + hh / 2.0 } else { r.bottom() - hh / 2.0 }, if k == 0 { xx + hw / 2.0 } else { xx - hw / 2.0 });
                    let hr = Rect::from_center_size(pos2(hx, hy), vec2(hw, hh));
                    let round = if k == 0 { egui::CornerRadius { nw: 0, ne: 6, sw: 0, se: 6 } } else { egui::CornerRadius { nw: 6, ne: 0, sw: 6, se: 0 } };
                    p.rect_filled(hr, round, if sel { pal().accent } else { pal().raise2 });
                    if r == detail {
                        if sel { p.rect_stroke(hr.expand(1.0), round, Stroke::new(1.5, pal().fg), egui::StrokeKind::Outside); }
                        for dx in [-3.0, 3.0] { p.line_segment([pos2(hx + dx, hy - 6.0), pos2(hx + dx, hy + 6.0)], Stroke::new(1.5, if sel { alpha(pal().ink, 0.7) } else { pal().accent })); }
                    }
                }
            }
            // where each stylus is now: one alone in the text's colour, more each in its own shade (as on the stage),
            // its number by its head on the close-up
            let nh = heads.len();
            for (k, &t) in heads.iter().enumerate() {
                let xx = tx(t);
                let col = if nh > 1 { stylus_shade(k, nh) } else { pal().fg };
                if xx >= r.left() && xx <= r.right() {
                    p.line_segment([pos2(xx, r.top()), pos2(xx, r.bottom())], Stroke::new(2.0, col));
                    if r == detail {
                        p.add(egui::Shape::convex_polygon(vec![pos2(xx - 5.0, r.top()), pos2(xx + 5.0, r.top()), pos2(xx, r.top() + 6.0)], col, Stroke::NONE));
                        if nh > 1 { p.text(pos2(xx + 4.0, r.top() + 8.0), Align2::LEFT_TOP, format!("{}", k + 1), FontId::proportional(9.5), col); }
                    }
                }
            }
            // the overview: a bracket over what the close-up shows
            if r == over {
                let (a, b) = (tx(view.0).max(r.left() + 1.0), tx(view.1).min(r.right() - 1.0));
                if b > a {
                    let st = Stroke::new(1.5, alpha(pal().fg, 0.75));
                    for y in [r.top() + 0.75, r.bottom() - 0.75] { p.line_segment([pos2(a, y), pos2(b, y)], st); }
                    for x in [a, b] {
                        p.line_segment([pos2(x, r.top()), pos2(x, r.top() + 6.0)], st);
                        p.line_segment([pos2(x, r.bottom() - 6.0), pos2(x, r.bottom())], st);
                    }
                }
            }
            if r == detail {
                let f = FontId::proportional(10.0);
                // the loop's length, in a chip at the top; zoomed by hand, what is shown
                let s = if zoomed { format!("{} – {} · double-tap fits", fmt_t3(v.0.max(0.0)), fmt_t3(v.1.min(secs))) } else { format!("loop {}", fmt_span(d.len)) };
                let g = p.layout_no_wrap(s, f.clone(), pal().fg);
                let cs = g.size() + vec2(14.0, 6.0);
                let cr = Rect::from_min_size(pos2(r.right() - 4.0 - cs.x, r.top() + 4.0), cs);
                p.rect_filled(cr, 9.0, alpha(pal().deep, 0.85));
                p.galley(cr.center() - g.size() / 2.0, g, pal().fg);
            }
        }
        // fingers on the strips
        if pk.is_some() {
            for (r, big) in [(over, true), (detail, false)] {
                let resp = ui.interact(r, ui.scope_id().with(("deck-strip", big)), if big { egui::Sense::drag() } else { egui::Sense::click_and_drag() });
                if !big && resp.double_clicked() { self.deck_zoom = None; self.deck_drag = None }
                // a tap on a handle of the close-up chooses it for the nudges
                if !big && resp.clicked() {
                    if let Some(q) = resp.interact_pointer_pos() {
                        let tx = |t: f64| r.left() + ((t - view.0) / (view.1 - view.0)) as f32 * r.width();
                        let (ds, de) = ((q.x - tx(d.start) - 9.0).abs(), (q.x - tx(d.start + d.len) + 9.0).abs());
                        let pick = if ds < 26.0 && de < 26.0 { Some(if q.y < r.center().y { 0 } else { 1 }) } else if ds < 26.0 { Some(0) } else if de < 26.0 { Some(1) } else { None };
                        // a tap on the loop itself: the nudges move the whole loop
                        let body = q.x > tx(d.start) && q.x < tx(d.start + d.len);
                        if let Some(k) = pick.or(body.then_some(2)) { self.deck_end = k; self.buzz(3) }
                    }
                }
                // two fingers on the close-up zoom it: no marker moves under them
                if !big && self.deck_pinch { continue }
                let v = if big { (0.0, secs) } else { view };
                let tof = |x: f32| v.0 + ((x - r.left()) / r.width()) as f64 * (v.1 - v.0);
                if resp.drag_started() {
                    if let Some(q) = resp.interact_pointer_pos() {
                        let t = tof(q.x);
                        let grab = if big { 14.0 } else { 22.0 } / r.width() as f64 * (v.1 - v.0);
                        // near both ends (a short loop zoomed out): the handle's half of the strip says which
                        let (ds, de) = ((t - d.start).abs(), (t - d.start - d.len).abs());
                        let what = if ds < grab && de < grab { if q.y < r.center().y { 0 } else { 1 } }
                            else if ds < grab { 0 } else if de < grab { 1 } else { 2 };
                        self.deck_end = what;
                        // the whole sample: a press off the loop brings the loop there (snapping: starting on the
                        // transient nearest the press)
                        if big && what == 2 && (t < d.start || t > d.start + d.len) {
                            d.start = if d.snap { snap(t, secs, r.width()) } else { t - d.len / 2.0 }.clamp(0.0, (secs - d.len).max(0.0))
                        }
                        self.deck_drag = Some(DeckDrag { what, start0: d.start, len0: d.len, t0: t, view: v, close: !big });
                        self.buzz(4);
                    }
                }
                if resp.dragged() {
                    if let (Some(g), Some(q)) = (self.deck_drag, resp.interact_pointer_pos()) {
                        let v = g.view;
                        let t = v.0 + ((q.x - r.left()) / r.width()) as f64 * (v.1 - v.0);
                        let dt = t - g.t0;
                        let end0 = g.start0 + g.len0;
                        let (span, wd) = (v.1 - v.0, r.width());
                        // the in point keeps the out where it is, the out keeps the in, the body moves both
                        match g.what {
                            0 => { d.start = snap(g.start0 + dt, span, wd).clamp(0.0, end0 - 0.02); d.len = end0 - d.start }
                            1 => d.len = (snap(end0 + dt, span, wd) - d.start).clamp(0.02, (secs - d.start).max(0.02)),
                            _ => d.start = snap(g.start0 + dt, span, wd).clamp(0.0, (secs - d.len).max(0.0)),
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.deck_drag = None;
                }
            }
        }
        // the styluses: a chip each in its shade (× takes an extra off; the last stays), and + adds one (cogs-sim
        // Deck::add_stylus: half a turn round, then the quarters)
        {
            let n = d.styluses.len();
            let mut drop = None;
            let mut add = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_sized([44.0, 26.0], egui::Label::new(RichText::new(if n > 1 { "styluses" } else { "stylus" }).size(10.5).color(pal().caption)));
                for k in 0..n {
                    let col = stylus_shade(k, n);
                    let wd = if n > 1 { 54.0 } else { 34.0 };
                    let (r, _) = ui.allocate_exact_size(vec2(wd, 26.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(r, 13.0, pal().raise);
                    p.circle_filled(pos2(r.left() + 12.0, r.center().y), 4.5, col);
                    p.text(pos2(r.left() + 21.0, r.center().y), Align2::LEFT_CENTER, format!("{}", k + 1), FontId::proportional(12.0), pal().fg);
                    if n > 1 {
                        let x = Rect::from_center_size(pos2(r.right() - 13.0, r.center().y), vec2(24.0, 26.0));
                        let resp = ui.interact(x, ui.scope_id().with(("stylus-x", k)), egui::Sense::click());
                        let st = Stroke::new(1.5, if resp.is_pointer_button_down_on() { pal().bad } else { pal().caption });
                        let c = x.center();
                        p.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], st);
                        p.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], st);
                        if resp.clicked() { drop = Some(k) }
                    }
                }
                if n < cogs_sim::deck::STYLI {
                    let r = ui.add_sized([74.0, 26.0], egui::Button::new(RichText::new("+ stylus").size(11.5).color(pal().fg)).fill(pal().line).corner_radius(13.0));
                    if r.clicked() { add = true }
                }
            });
            if let Some(k) = drop { if d.remove_stylus(k) { say = Some(format!("Stylus {} · off", k + 1)); self.buzz(4) } }
            if add { if let Some(k) = d.add_stylus() { say = Some(format!("Stylus {} · on at {:.0}°", k + 1, d.styluses[k] * 180.0 / std::f64::consts::PI)); self.buzz(4) } }
            ui.add_space(2.0);
        }
        // the nudges, under the close-up, as its handles move: the handle last taken there (the start, the end, or
        // the loop's body) is the one nudged; |< >| to the transient before or after. At the row's far ends the whole
        // loop back or on by its own length (only where a whole loop fits, so it keeps its phase)
        {
            let hi_s = if secs > 0.0 { secs } else { 1e6 };
            let what = self.deck_end.min(2);
            let v = if what == 1 { d.start + d.len } else { d.start };
            let (lo, hi) = match what { 0 => (0.0, d.start + d.len - 0.02), 1 => (d.start + 0.02, hi_s), _ => (0.0, (hi_s - d.len).max(0.0)) };
            let set = |d: &mut Deck, t: f64| {
                let t = t.clamp(lo, hi.max(lo));
                match what { 0 => { let e = d.start + d.len; d.start = t; d.len = e - t } 1 => d.len = t - d.start, _ => d.start = t }
            };
            let mut go = None;
            let mut shift = None;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let end = if secs > 0.0 { secs } else { f64::INFINITY };
                let (vw, mw) = (78.0, 44.0);
                let bw = ((ui.available_width() - vw - 2.0 * mw - 6.0 * 4.0) / 4.0).floor().max(30.0);
                if glyph_btn(ui, vec2(mw, 36.0), d.start - d.len >= -1e-9, |p, c, col| move_glyph(p, c, col, -1.0)).clicked() {
                    shift = Some(((d.start - d.len).max(0.0), "back"));
                }
                let ons = pk.as_ref().filter(|p| !p.onsets.is_empty());
                if glyph_btn(ui, vec2(bw, 36.0), ons.and_then(|p| p.onset_before(v)).is_some(), |p, c, col| jump_glyph(p, c, col, -1.0)).clicked() {
                    go = ons.and_then(|p| p.onset_before(v));
                }
                if let Some(n) = repeat_btn(ui, "−", vec2(bw, 36.0), v > lo + 1e-9) { go = Some(v - 0.001 * n) }
                let mut x = v;
                if ui.add_sized([vw, 36.0], egui::DragValue::new(&mut x).range(lo..=hi.max(lo)).speed(0.001).max_decimals(3).custom_formatter(|x, _| fmt_t3(x))).changed() { go = Some(x) }
                if let Some(n) = repeat_btn(ui, "+", vec2(bw, 36.0), v < hi - 1e-9) { go = Some(v + 0.001 * n) }
                if glyph_btn(ui, vec2(bw, 36.0), ons.and_then(|p| p.onset_after(v)).is_some(), |p, c, col| jump_glyph(p, c, col, 1.0)).clicked() {
                    go = ons.and_then(|p| p.onset_after(v));
                }
                if glyph_btn(ui, vec2(mw, 36.0), d.start + 2.0 * d.len <= end + 1e-9, |p, c, col| move_glyph(p, c, col, 1.0)).clicked() {
                    shift = Some(((d.start + d.len).min((end - d.len).max(0.0)), "on"));
                }
            });
            if let Some(t) = go { set(&mut d, t); self.buzz(3) }
            if let Some((t, way)) = shift {
                d.start = t;
                say = Some(format!("Loop moved {way} · at {}", fmt_t3(t)));
                self.buzz(3);
            }
        }

        // ---------- play: the controls a set needs at hand ----------
        let mut cue_tap = None;
        card(ui, "", |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut pitch_col: Option<Rect> = None;
            let gap = 4.0;
            let kw = ((ui.available_width() - 3.0 * gap) / 4.0).floor().max(KNOB_W);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                // level: up to 150 %, unity marked
                // setting a cue, each knob shows and sets the cue's own (a double tap gives it back to the deck)
                let lv = if ek.is_some() { m.level.unwrap_or(d.level) } else { d.level };
                let k = knob(ui, "deck-level", kw, "level", &format!("{}%", (lv * 100.0).round()), lv / 1.5, 0.0, &[1.0 / 1.5], live.level.map(|x| x / 1.5));
                if let Some(n) = k.to { let x = ((n * 1.5).clamp(0.0, 1.5) * 100.0).round() / 100.0; if ek.is_some() { m.level = Some(x) } else { d.level = x } }
                if k.reset { if ek.is_some() { m.level = None } else { d.level = 0.8 } }
                cue_mark(ui, k.rect, ek.map(|_| m.level.is_some()), live.level.is_some());
                // pitch: octaves and semitones as one knob, octaves ticked; the dot is the pitch heard, the disc's
                // speed in it unless keylocked
                let deck_semis = d.oct * 12.0 + d.semi;
                // setting a cue: its offset on the deck's pitch
                let semis = if ek.is_some() { m.semi.unwrap_or(0.0) } else { deck_semis };
                let base = if ek.is_some() { deck_semis + semis } else { deck_semis + live.semi.unwrap_or(0.0) };
                let heard = if d.keylock || rate.abs() < 1e-3 { base } else { base + 12.0 * rate.abs().log2() };
                let heard = if ek.is_some() { heard - deck_semis } else { heard };
                let st = |x: f64| { let n = x.round() as i32; if n == 0 { "0".to_string() } else if n < 0 { format!("−{}", -n) } else { format!("+{n}") } };
                // the pitch heard, when the disc's speed moves it off the setting
                let ptxt = format!("{} st", st(semis));
                let k = knob(ui, "deck-pitch", kw, "pitch", &ptxt, (semis + 36.0) / 72.0, 0.5,
                    &[12.0 / 72.0, 24.0 / 72.0, 48.0 / 72.0, 60.0 / 72.0], (ek.is_none() && (heard - semis).abs() > 0.05).then(|| ((heard + 36.0) / 72.0).clamp(0.0, 1.0)));
                if let Some(n) = k.to {
                    let s = (n * 72.0 - 36.0).round().clamp(-36.0, 36.0);
                    if ek.is_some() { if s != semis { m.semi = Some(s) } }
                    else if s != semis { d.oct = (s / 12.0).trunc(); d.semi = s - d.oct * 12.0 }
                }
                if k.reset { if ek.is_some() { m.semi = None } else { d.oct = 0.0; d.semi = 0.0 } }
                cue_mark(ui, k.rect, ek.map(|_| m.semi.is_some()), live.semi.is_some());
                pitch_col = Some(k.rect);
                // the pitch heard, when the disc's speed moves it off the setting: under the value, in the dot's blue
                if ek.is_some() {
                    // setting a cue: its offset is on top of the deck's pitch, said under it
                    ui.painter().text(pos2(k.rect.center().x, k.rect.bottom() + 5.0), Align2::CENTER_CENTER, format!("on deck {}", st(deck_semis)), FontId::proportional(10.0), pal().accent);
                } else if (heard - semis).abs() > 0.5 {
                    ui.painter().text(pos2(k.rect.center().x, k.rect.bottom() + 5.0), Align2::CENTER_CENTER, format!("hears {}", st(heard)), FontId::proportional(10.0), pal().sel);
                }
                // the DJ filter: left low-pass, right high-pass, the middle off
                let fv = if ek.is_some() { m.filter.unwrap_or(d.filter) } else { d.filter };
                let k = knob(ui, "deck-filter", kw, "filter", &filter_text(fv), (fv + 1.0) / 2.0, 0.5, &[], live.filter.map(|x| (x + 1.0) / 2.0));
                if let Some(n) = k.to {
                    let f = n * 2.0 - 1.0;
                    // a detent at off
                    let f = if f.abs() < 0.04 { 0.0 } else { (f.clamp(-1.0, 1.0) * 200.0).round() / 200.0 };
                    if ek.is_some() { m.filter = Some(f) } else { d.filter = f }
                }
                if k.reset { if ek.is_some() { m.filter = None } else { d.filter = 0.0 } }
                cue_mark(ui, k.rect, ek.map(|_| m.filter.is_some()), live.filter.is_some());
                // the speed: the loop against the disc's turn, live (left backwards, right forwards, top stopped)
                let at_turn = turn > 0.0 && ((d.len - turn) / turn).abs() < 2e-3;
                if speed_tile(ui, kw, rate, turn > 0.0, at_turn) {
                    d.len = if secs > 0.0 { turn.min(secs - d.start).max(0.02) } else { turn };
                    self.buzz(4);
                }
            });
            // room under the knobs for the pitch's 'hears' line
            ui.add_space(8.0);
            // under the pitch: a semitone down or up, the knob's fine steps at hand (setting a cue: its own offset)
            if let Some(pr) = pitch_col {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), egui::Sense::hover());
                let r = Rect::from_min_size(pos2(pr.left(), row.top()), vec2(pr.width(), row.height()));
                let semis = if ek.is_some() { m.semi.unwrap_or(0.0) } else { d.oct * 12.0 + d.semi };
                let mut step = 0.0;
                ui.scope_builder(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let hw = ((r.width() - 2.0) / 2.0).floor();
                    if repeat_btn(ui, "−1", vec2(hw, 30.0), semis > -36.0).is_some() { step = -1.0 }
                    if repeat_btn(ui, "+1", vec2(r.width() - 2.0 - hw, 30.0), semis < 36.0).is_some() { step = 1.0 }
                });
                if step != 0.0 && ek.is_some() {
                    m.semi = Some((semis + step).clamp(-36.0, 36.0));
                    self.buzz(3);
                } else if step != 0.0 {
                    let s = (semis + step).clamp(-36.0, 36.0);
                    d.oct = (s / 12.0).trunc();
                    d.semi = s - d.oct * 12.0;
                    self.buzz(3);
                }
                ui.add_space(2.0);
            }
            // the switches, each under the knob it goes with: how it stops under the level, keylock under the
            // pitch, snap, the way it turns under the speed
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let hw = ((kw - 2.0) / 2.0).floor();
                    // vinyl winds down to silence, hold stutters a slice where it stopped
                    if tog(ui, hw, "vinyl", !d.hold, Icon::Vinyl, Seg::Left).clicked() { d.hold = false }
                    if tog(ui, kw - 2.0 - hw, "hold", d.hold, Icon::Hold, Seg::Right).clicked() { d.hold = true }
                });
                if tog(ui, kw, "key", d.keylock, Icon::Lock(d.keylock), Seg::One).clicked() { d.keylock = !d.keylock }
                if tog(ui, kw, "snap", d.snap, Icon::Snap, Seg::One).clicked() {
                    d.snap = !d.snap;
                    // turned on: onto the transient nearest where it is
                    if d.snap { if let Some(p) = pk.as_ref() { d.start = p.magnet(d.start, SNAP_PT as f64 / detail.width() as f64 * (view.1 - view.0)).min((secs - d.len).max(0.0)) } }
                }
                if tog(ui, kw, if d.flip { "flip · rev" } else { "flip" }, d.flip, if d.flip { Icon::Ccw } else { Icon::Cw }, Seg::One).clicked() { d.flip = !d.flip }
            });
            ui.add_space(2.0);
            // the pads' row: cues or loop rolls, and what they do
            let roll_now = d.roll_n();
            let mut roll_off = false;
            if self.deck_roll_mode { self.deck_del = false }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(m) = mode_switch(ui, self.deck_roll_mode) { self.deck_roll_mode = m; self.buzz(3) }
                let del_w = if self.deck_roll_mode { 0.0 } else { 48.0 };
                if !self.deck_roll_mode && roll_now > 1.0 {
                    // a roll latched while the cues show: lit, a tap lets it go
                    if chip(ui, &format!("roll {}", roll_name(roll_now)), true, pal().accent, true).clicked() { roll_off = true }
                } else {
                    let any = d.cues.iter().any(|c| c.is_some());
                    let editing = ek.map(|k| format!("cue {} · its own settings", k + 1));
                    let hint = if self.deck_roll_mode { "tap latches · hold rolls · slide across" }
                        else if let Some(e) = editing.as_deref() { e }
                        else if self.deck_del { "tap a cue to clear it" }
                        else if !any { "tap a pad to keep this loop there" } else { "tap a cue to jump · hold one for its own settings" };
                    let del_w = if ek.is_some() { if m.any() { 120.0 } else { 60.0 } } else { del_w };
                    let wd = (ui.available_width() - del_w - 8.0).max(0.0);
                    let ink = if ek.is_some() { pal().accent } else if self.deck_del { pal().bad } else { pal().dim };
                    ui.add_sized([wd, 24.0], egui::Label::new(RichText::new(hint).size(10.5).color(ink)).truncate());
                }
                if let (false, Some(k)) = (self.deck_roll_mode, ek) {
                    // setting a cue: done lets it go; reset gives all its knobs back to the deck
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if chip(ui, "done", true, pal().accent, false).clicked() { self.deck_cue_edit = None; self.buzz(4) }
                        if m.any() && chip(ui, "reset", false, pal().accent, false).clicked() {
                            m = Default::default();
                            say = Some(format!("Cue {} · back to the deck's settings", k + 1));
                            self.buzz(6);
                        }
                    });
                } else if !self.deck_roll_mode {
                    // delete: armed, the next cue tapped is cleared (then it disarms)
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let any = d.cues.iter().any(|c| c.is_some());
                        let r = ui.add_enabled_ui(any || self.deck_del, |ui| chip(ui, "del", self.deck_del, pal().bad, false)).inner;
                        if r.clicked() { self.deck_del = !self.deck_del; self.buzz(3) }
                    });
                }
            });
            if self.deck_roll_mode {
                self.roll_pads(ui, id, &d);
            } else if let Some(t) = self.cue_pads(ui, id, &mut d, pk.as_ref()) {
                match t {
                    CueAct::Play(k) => cue_tap = Some(k),
                    CueAct::Edit(k) => say = Some(format!("Cue {} · its own settings: turn a knob", k + 1)),
                    CueAct::Done(k) => say = Some(format!("Cue {} · set", k + 1)),
                    CueAct::Kept(k) => say = Some(format!("Cue {} · kept {}", k + 1, fmt_span(d.len))),
                    CueAct::Cleared(k) => say = Some(format!("Cue {} · cleared", k + 1)),
                }
            }
            if roll_off { self.deck_roll_pending = Some((id, 1.0)) }
        });

        // ---------- the tabs: the loop finely, the tone, the files ----------
        ui.add_space(2.0);
        if d.sample.is_empty() && !self.deck_tab_set { self.deck_tab = 2 }
        let tall = self.sheet.as_ref().map_or(false, |s| s.tall);
        ui.horizontal(|ui| {
            let gap = 3.0;
            ui.spacing_mut().item_spacing.x = gap;
            let tw = ((ui.available_width() - 3.0 * gap) / 4.0).floor();
            // (the files keep their place as tab 2; the macros' page, 3, shows before them)
            for (i, t) in [(0usize, "Loop"), (1, "Tone"), (3, "Mod"), (2, "Files")] {
                let on = self.deck_tab == i as u8;
                let txt = RichText::new(t).size(13.0).color(if on && tall { pal().ink } else { pal().fg });
                let r = ui.add_sized([tw, 40.0], egui::Button::new(txt).selected(on && tall));
                // the tone tab says when the sound is shaped: a band killed (red), the isolator or resonance moved
                if i == 1 || i == 3 {
                    let dot = if d.kill.iter().any(|k| *k) { Some(pal().bad) } else if d.eq != [0.0; 3] || d.res != 0.0 { Some(pal().accent) } else { None };
                    let dot = if i == 3 { (!d.mods.routes.is_empty()).then(|| pal().orange) } else { dot };
                    if let Some(c) = dot.map(|c| if on && tall && c == pal().accent { pal().ink } else { c }) {
                        let g = ui.painter().layout_no_wrap(t.to_string(), FontId::proportional(13.0), pal().fg);
                        ui.painter().circle_filled(pos2(r.rect.center().x + g.size().x / 2.0 + 8.0, r.rect.center().y - 5.0), 3.5, c);
                    }
                }
                if r.clicked() {
                    // a tab raises the sheet to show it; the shown one, tapped, lowers it again
                    let was = on && tall;
                    self.deck_tab = i as u8;
                    self.deck_tab_set = true;
                    if let Some(sh) = &mut self.sheet { sh.tall = !was }
                }
            }
        });
        // the sheet sized to this: down to the tab bar, then the page
        self.deck_low_h = (ui.min_rect().bottom() - area.top()) as f64 + 4.0;
        // low, the sheet ends at the tab bar: no page cut off under it
        if tall { let sa = egui::ScrollArea::vertical().id_salt(("deck-tab", self.deck_tab)).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match self.deck_tab {
                0 => card(ui, "", |ui| {
                    // the length: halved, doubled, or one turn of the disc
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_sized([44.0, 36.0], egui::Label::new(RichText::new("length").size(11.0).color(pal().caption)));
                        let max = if secs > 0.0 { (secs - d.start).max(0.02) } else { 60.0 };
                        if ui.add_enabled(d.len / 2.0 >= 0.02, egui::Button::new("½").min_size(vec2(48.0, 36.0))).clicked() { d.len = (d.len / 2.0).max(0.02) }
                        let mut l = d.len;
                        if ui.add_sized([96.0, 36.0], egui::DragValue::new(&mut l).range(0.02..=max.min(60.0)).speed(0.002).max_decimals(3).custom_formatter(|x, _| fmt_t3(x))).changed() { d.len = l }
                        if ui.add_enabled(d.len * 2.0 <= max + 1e-9, egui::Button::new("×2").min_size(vec2(48.0, 36.0))).clicked() { d.len = (d.len * 2.0).min(max) }
                        if ui.add_enabled(turn > 0.0, egui::Button::new("1 turn").min_size(vec2(0.0, 36.0))).clicked() {
                            d.len = if secs > 0.0 { turn.min(secs - d.start).max(0.02) } else { turn };
                        }
                    });
                    if turn > 0.0 { ui.label(RichText::new(format!("one turn of the disc takes {}", fmt_span(turn))).size(10.5).color(pal().dim)); }
                }),
                1 => card(ui, "", |ui| {
                    tone_graph(ui, &d);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        // the filter's own knob is in the play card above: here its resonance and the isolator, four
                        // columns as the play card has
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let kw = ((ui.available_width() - 12.0) / 4.0).floor();
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let rv = if ek.is_some() { m.res.unwrap_or(d.res) } else { d.res };
                            let k = knob(ui, "deck-res", kw, "resonance", &format!("{}%", (rv * 100.0).round()), rv, 0.0, &[], live.res);
                            if let Some(n) = k.to { let x = (n.clamp(0.0, 1.0) * 100.0).round() / 100.0; if ek.is_some() { m.res = Some(x) } else { d.res = x } }
                            if k.reset { if ek.is_some() { m.res = None } else { d.res = 0.0 } }
                            cue_mark(ui, k.rect, ek.map(|_| m.res.is_some()), live.res.is_some());
                            // the way back: resonance and the isolator flat, nothing killed (quiet when it is)
                            let flat = d.res == 0.0 && d.eq == [0.0; 3] && d.kill == [false; 3];
                            let r = ui.add_enabled_ui(!flat, |ui| ui.add_sized([kw, 44.0], egui::Button::new(RichText::new("flat").size(13.0).color(if flat { pal().dim } else { pal().fg })).fill(pal().raise))).inner;
                            if r.clicked() { d.res = 0.0; d.eq = [0.0; 3]; d.kill = [false; 3]; self.buzz(4) }
                        });
                        // the isolator: each band's level, its kill under it
                        let (lo, hi) = (cogs_sim::deck::EQ_MIN, cogs_sim::deck::EQ_MAX);
                        for (i, name) in ["low", "mid", "high"].into_iter().enumerate() {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let t = if d.kill[i] { "killed".to_string() } else if d.eq[i] == 0.0 { "0 dB".into() } else { format!("{:+.1} dB", d.eq[i]) };
                                ui.add_enabled_ui(true, |ui| {
                                    if d.kill[i] { ui.multiply_opacity(0.45) }
                                    let k = knob(ui, &format!("deck-eq{i}"), kw, name, &t, (d.eq[i] - lo) / (hi - lo), (0.0 - lo) / (hi - lo), &[], None);
                                    if let Some(n) = k.to { let v = lo + n.clamp(0.0, 1.0) * (hi - lo); d.eq[i] = if v.abs() < 0.75 { 0.0 } else { (v * 2.0).round() / 2.0 } }
                                    if k.reset { d.eq[i] = 0.0 }
                                });
                                let kill = d.kill[i];
                                let r = ui.add_sized([kw, 44.0], egui::Button::new(RichText::new("kill").size(13.0).color(if kill { pal().ink } else { pal().fg })).fill(if kill { pal().bad } else { pal().line }));
                                if r.clicked() { d.kill[i] = !d.kill[i] }
                            });
                        }
                    });
                }),
                3 => if let Some(s) = self.deck_mod_page(ui, w, id, &mut d) { say = Some(s) },
                _ => card(ui, "", |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if lib.can_pick {
                        let label = match &lib.folder { Some(f) => format!("folder: {f} · change"), None => "choose a samples folder".into() };
                        if ui.add_sized([ui.available_width(), 40.0], egui::Button::new(RichText::new(label).color(if lib.folder.is_some() { pal().caption } else { pal().accent }))).clicked() {
                            self.out.push(StageOut::SampleFolder);
                        }
                    }
                    for f in &lib.files {
                        let on = *f == d.sample;
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), egui::Sense::click());
                        let p = ui.painter();
                        p.rect_filled(r, 8.0, if on { pal().accent } else if resp.is_pointer_button_down_on() { pal().raise } else { pal().line });
                        let ext = f.rsplit_once('.').map_or("", |(_, e)| e);
                        p.text(r.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, short(f, 34), FontId::proportional(14.0), if on { pal().ink } else { pal().fg });
                        let s = lib.state(f);
                        let tag = if s.is_empty() || s == "not loaded" { ext.to_lowercase() } else { s.to_string() };
                        p.text(r.right_center() - vec2(12.0, 0.0), Align2::RIGHT_CENTER, tag, FontId::proportional(10.5), if on { pal().ink } else if s == "can't read" { pal().bad } else { pal().caption });
                        if resp.clicked() && !on { choose = Some(f.clone()) }
                    }
                    if lib.folder.is_some() && lib.files.is_empty() { ui.label(RichText::new("no audio files in the folder").color(pal().dim)); }
                    if !lib.can_pick && lib.files.is_empty() { ui.label(RichText::new("no samples folder here").color(pal().dim)); }
                }),
            }
            ui.add_space(8.0);
        }); self.deck_page_h = sa.content_size.y as f64; }
        if std::mem::take(&mut self.deck_close) { self.close_sheet() }
        if let Some(f) = choose.filter(|f| *f != d.sample) {
            d.sample = f.clone();
            d.start = 0.0;
            // snapping: the loop starts on the sample's first transient, once it is known
            if d.snap { self.deck_autostart = Some((id, f.clone())) }
            self.out.push(StageOut::LoadSample(f));
        }
        self.roll_step(w, ci, id, &mut d);
        // a cue's own settings changed: kept on its pad, and said as the deck's would be, under its name
        if let (Some(k), true) = (ek, m != mods_before) {
            if say.is_none() {
                let as_deck = |x: &CueMods| { let mut y = d.clone(); y.level = x.level.unwrap_or(d.level); y.filter = x.filter.unwrap_or(d.filter); y.res = x.res.unwrap_or(d.res); y.semi = x.semi.unwrap_or(0.0); y.oct = 0.0; y };
                say = describe(&as_deck(&mods_before), &as_deck(&m)).map(|t| format!("Cue {} · {t}", k + 1));
            }
            d.set_cue_mods(k, m);
        }
        if let Some(t) = say.or_else(|| (d.sample == before.sample).then(|| describe(&before, &d)).flatten()) {
            self.deck_say = Some((t, ui.input(|i| i.time) + 1.8));
        }
        if d != before {
            d.start = d.start.max(0.0);
            d.len = d.len.max(0.02);
            w.cogs[ci].set_deck(&d);
            self.changed(w, false);
        }
        if let Some(k) = cue_tap {
            if w.deck_cue(ci, k) {
                self.buzz(6); self.changed(w, false);
                if let Some(Some(q)) = d.cues.get(k) { self.deck_say = Some((format!("Cue {} · {}", k + 1, fmt_span(q.1)), ui.input(|i| i.time) + 1.8)) }
            }
        }
    }
}

/// The loop rolls on the pads, by size: halves to thirty-seconds of the loop (thirds, sixths and twelfths are the
/// triplets).
const ROLLS: [f64; 8] = [2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 32.0];
/// A press this short, not slid, is a tap: it latches the roll (else the roll lasts while held).
const ROLL_TAP: f64 = 0.3;
fn roll_name(n: f64) -> String { format!("1/{}", n as u32) }
fn triplet(n: f64) -> bool { (n as u32) % 3 == 0 }

/// How near (points) a transient must be for snapping to take it.
const SNAP_PT: f32 = 14.0;

/// A button that steps on the press and, held, repeats: a step a frame-ish after a moment, ten at a time after a
/// second. Some(how many steps) when it steps.
fn repeat_btn(ui: &mut egui::Ui, label: &str, size: egui::Vec2, enabled: bool) -> Option<f64> {
    let resp = ui.add_enabled(enabled, egui::Button::new(RichText::new(label).size(16.0)).min_size(size).sense(egui::Sense::click()));
    let key = resp.id.with("rep");
    let (now, pressed, held, origin) = ui.input(|i| (i.time, i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.press_origin()));
    let mine = enabled && origin.map_or(false, |o| resp.rect.contains(o));
    if !enabled || !held || !mine { ui.data_mut(|m| m.remove::<(f64, f64)>(key)); return None }
    if pressed { ui.data_mut(|m| m.insert_temp(key, (now, now))); return Some(1.0) }
    let Some((t0, last)) = ui.data(|m| m.get_temp::<(f64, f64)>(key)) else { return None };
    ui.ctx().request_repaint();
    let held_for = now - t0;
    if held_for < 0.4 || now - last < 0.06 { return None }
    ui.data_mut(|m| m.insert_temp(key, (t0, now)));
    Some(if held_for > 1.2 { 10.0 } else { 1.0 })
}

/// What changed on a deck, said plainly for the header's status line.
fn describe(a: &Deck, b: &Deck) -> Option<String> {
    let band = ["Low", "Mid", "High"];
    let on = |x: bool| if x { "on" } else { "off" };
    Some(if a.level != b.level { format!("Level · {}%", (b.level * 100.0).round()) }
    else if a.pitch() != b.pitch() { if b.pitch() == 0.0 { "Pitch · 0 st".into() } else { format!("Pitch · {:+} st", b.pitch() as i32) } }
    else if a.filter != b.filter { format!("Filter · {}", filter_text(b.filter)) }
    else if a.res != b.res { format!("Resonance · {}%", (b.res * 100.0).round()) }
    else if let Some(i) = (0..3).find(|&i| a.kill[i] != b.kill[i]) { format!("{} · {}", band[i], if b.kill[i] { "killed" } else { "back" }) }
    else if let Some(i) = (0..3).find(|&i| a.eq[i] != b.eq[i]) { if b.eq[i] == 0.0 { format!("{} · 0 dB", band[i]) } else { format!("{} · {:+.1} dB", band[i], b.eq[i]) } }
    else if a.hold != b.hold { if b.hold { "Hold · stopped, a slice loops on".into() } else { "Vinyl · stopped, it goes quiet".into() } }
    else if a.keylock != b.keylock { format!("Key lock · {}{}", on(b.keylock), if b.keylock { ": the pitch stays put" } else { ": the pitch follows the speed" }) }
    else if a.snap != b.snap { format!("Snap · {}{}", on(b.snap), if b.snap { ": the loop's ends cling to transients" } else { "" }) }
    else if a.flip != b.flip { if b.flip { "Flip · the record reads backwards".into() } else { "Flip · off".into() } }
    else if a.roll_n() != b.roll_n() { if b.roll_n() > 1.0 { format!("Roll · {}", roll_name(b.roll_n())) } else { "Roll · off".into() } }
    else if a.len != b.len && a.start == b.start { format!("Out · {} · loop {}", fmt_t3(b.start + b.len), fmt_t3(b.len)) }
    else if a.start != b.start && (a.start + a.len - b.start - b.len).abs() < 1e-9 { format!("In · {} · loop {}", fmt_t3(b.start), fmt_t3(b.len)) }
    else if a.start != b.start && a.len == b.len { format!("Loop at {}", fmt_t3(b.start)) }
    else if a.len != b.len { format!("Out · {} · loop {}", fmt_t3(b.start + b.len), fmt_t3(b.len)) }
    else { return None })
}

/// The pads: eight in a row, or four by two where a row's would be narrower than a thumb.
const PAD_H: f32 = 46.0;
const PAD_GAP: f32 = 4.0;
const PAD_MIN_W: f32 = 44.0;
fn pad_cols(wd: f32) -> usize { if (wd - PAD_GAP * 7.0) / 8.0 >= PAD_MIN_W { 8 } else { 4 } }
fn pads_h(wd: f32) -> f32 { if pad_cols(wd) == 8 { PAD_H } else { PAD_H * 2.0 + PAD_GAP } }
fn pad_rects(area: Rect) -> Vec<Rect> {
    let cols = pad_cols(area.width());
    let pw = ((area.width() - PAD_GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    (0..8).map(|k| Rect::from_min_size(pos2(area.left() + (k % cols) as f32 * (pw + PAD_GAP), area.top() + (k / cols) as f32 * (PAD_H + PAD_GAP)), vec2(pw, PAD_H))).collect()
}
/// The pad nearest a point (the gaps belong to the nearer pad).
fn pad_near(rects: &[Rect], q: Pos2) -> usize {
    (0..rects.len()).min_by(|&a, &b| rects[a].distance_sq_to_pos(q).total_cmp(&rects[b].distance_sq_to_pos(q))).unwrap_or(0)
}
/// What a cue pad did.
enum CueAct { Play(usize), Kept(usize), Cleared(usize), Edit(usize), Done(usize) }

/// A small rounded chip: lit (filled with `col`) or quiet (outlined); a drawn cross after the text if `cross`.
pub(super) fn chip(ui: &mut egui::Ui, text: &str, lit: bool, col: Color32, cross: bool) -> egui::Response {
    let en = ui.is_enabled();
    let ink = if lit { pal().ink } else if en { col } else { pal().dim };
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(11.5), ink);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + if cross { 38.0 } else { 24.0 }, 24.0), egui::Sense::click());
    let p = ui.painter();
    let down = resp.is_pointer_button_down_on();
    if lit { p.rect_filled(r, 12.0, if down { alpha(col, 0.7) } else { col }); }
    else { p.rect_filled(r, 12.0, if down { pal().raise2 } else { pal().raise }); p.rect_stroke(r, 12.0, Stroke::new(1.0, if en { alpha(col, 0.7) } else { pal().line }), egui::StrokeKind::Inside); }
    p.galley(pos2(r.left() + 12.0, r.center().y - g.size().y / 2.0), g, ink);
    if cross {
        // drawn (fonts may lack the glyph)
        let c = pos2(r.right() - 14.0, r.center().y);
        p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], Stroke::new(1.6, ink));
        p.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], Stroke::new(1.6, ink));
    }
    resp
}

/// A finger on the roll pads.
#[derive(Clone, Copy, Debug)]
pub struct RollPress { t0: f64, k: usize, x0: f32, slid: bool, latch: f64 }

impl Stage {
    /// The eight roll pads, one gesture across them all: the pad under the finger rolls while it is down and sliding
    /// changes which; a short tap latches it (the lit one, tapped, lets go); a hold goes back to what was latched.
    fn roll_pads(&mut self, ui: &mut egui::Ui, id: u32, d: &Deck) {
        let wd = ui.available_width();
        let (row, resp) = ui.allocate_exact_size(vec2(wd, pads_h(wd)), egui::Sense::click_and_drag());
        let rects = pad_rects(row);
        let pad_at = |q: Pos2| pad_near(&rects, q);
        let ok = |k: usize| !d.sample.is_empty() && d.len / ROLLS[k] >= 0.02;
        let (now, pos, held, origin) = ui.input(|i| (i.time, i.pointer.interact_pos(), i.pointer.primary_down(), i.pointer.press_origin()));
        // egui lets go of a widget under a finger held still past a long touch: the press is the pointer's, from
        // where it came down till it lifts
        let down = if self.deck_roll_press.is_some() { held } else { resp.is_pointer_button_down_on() || (held && origin.map_or(false, |o| row.contains(o))) };
        let latch_now = self.deck_roll_pending.filter(|p| p.0 == id).map_or(d.roll_n(), |p| p.1);
        let mut want = None;
        let mut buzz = 0;
        match (&mut self.deck_roll_press, down) {
            (None, true) => if let Some(q) = pos {
                let k = pad_at(q);
                self.deck_roll_press = Some(RollPress { t0: now, k, x0: q.x, slid: false, latch: latch_now });
                if ok(k) { want = Some(ROLLS[k]); buzz = 3 }
            },
            (Some(p), true) => {
                if let Some(q) = pos {
                    let k = pad_at(q);
                    if k != p.k { p.k = k; p.slid = true; if ok(k) { buzz = 2 } }
                    if (q.x - p.x0).abs() > 12.0 { p.slid = true }
                }
                want = Some(if ok(p.k) { ROLLS[p.k] } else { p.latch });
                ui.ctx().request_repaint();
            }
            (Some(p), false) => {
                let p = *p;
                self.deck_roll_press = None;
                let tap = !p.slid && now - p.t0 < ROLL_TAP && ok(p.k);
                want = Some(if tap { if p.latch == ROLLS[p.k] { 1.0 } else { ROLLS[p.k] } } else { p.latch });
            }
            (None, false) => {}
        }
        if buzz > 0 { self.buzz(buzz) }
        if let Some(n) = want.filter(|&n| n != latch_now) {
            self.deck_roll_pending = if n == d.roll_n() { None } else { Some((id, n)) };
        }
        // the pads: the roll heard lit, the one asked for (waiting for its edge) outlined, what a hold goes back to
        // marked
        let p = ui.painter();
        let press = self.deck_roll_press;
        let asked = self.deck_roll_pending.filter(|q| q.0 == id).map(|q| q.1);
        for (k, &n) in ROLLS.iter().enumerate() {
            let r = rects[k];
            let en = ok(k);
            let lit = d.roll_n() == n;
            let pressed = press.map_or(false, |q| q.k == k);
            p.rect_filled(r, 8.0, if lit { pal().accent } else if pressed && en { pal().raise2 } else { pal().raise });
            if asked == Some(n) && !lit { p.rect_stroke(r, 8.0, Stroke::new(1.5, pal().accent), egui::StrokeKind::Inside); }
            if press.map_or(false, |q| q.latch == n && q.latch > 1.0) && !lit { p.rect_stroke(r.shrink(3.0), 6.0, Stroke::new(1.0, alpha(pal().accent, 0.7)), egui::StrokeKind::Inside); }
            let ink = if !en { pal().dim } else if lit { pal().ink } else { pal().fg };
            // the fraction, stacked: 1 over a bar over the divisor
            let cx = r.center().x;
            p.text(pos2(cx, r.top() + 9.0), Align2::CENTER_CENTER, "1", FontId::proportional(11.5), ink);
            p.line_segment([pos2(cx - 7.0, r.top() + 16.5), pos2(cx + 7.0, r.top() + 16.5)], Stroke::new(1.2, ink));
            p.text(pos2(cx, r.top() + 25.0), Align2::CENTER_CENTER, format!("{}", n as u32), FontId::proportional(13.5), ink);
            // the triplets, quietly
            if triplet(n) { p.text(r.right_top() + vec2(-4.0, 3.0), Align2::RIGHT_TOP, "T", FontId::proportional(8.5), if lit { alpha(pal().ink, 0.6) } else { pal().caption }); }
            // n repeats, small
            let (x0, x1, y) = (r.left() + 5.0, r.right() - 5.0, r.bottom() - 9.0);
            let tw = (x1 - x0) / n as f32;
            let col = if !en { alpha(pal().dim, 0.6) } else if lit { alpha(pal().ink, 0.6) } else { pal().read };
            for i in 0..n as usize {
                let a = x0 + i as f32 * tw;
                let b = if tw >= 3.0 { a + tw - 1.0 } else { a + tw * 0.6 };
                p.rect_filled(Rect::from_min_max(pos2(a, y - 3.0), pos2(b.max(a + 0.6), y + 3.0)), if tw >= 4.0 { 1.0 } else { 0.0 }, col);
            }
        }
    }
    /// The eight cue pads: they act as the finger comes down (a set one plays its loop, an empty one keeps the loop
    /// now; with delete armed, a set one is cleared and delete disarms). A finger held on one does nothing more.
    fn cue_pads(&mut self, ui: &mut egui::Ui, id: u32, d: &mut Deck, pk: Option<&Peaks>) -> Option<CueAct> {
        let wd = ui.available_width();
        let (area, _) = ui.allocate_exact_size(vec2(wd, pads_h(wd)), egui::Sense::click());
        let rects = pad_rects(area);
        let (pressed, origin, held) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin(), i.pointer.primary_down()));
        // only a press that lands here (not one under a window over the sheet)
        let mine = ui.ctx().layer_id_at(origin.unwrap_or(area.center())) == Some(ui.layer_id());
        let at = origin.filter(|o| mine && area.contains(*o)).map(|o| pad_near(&rects, o));
        let mut act = None;
        let now = ui.input(|i| i.time);
        let editing = self.deck_cue_edit.filter(|e| e.0 == id).map(|e| e.1);
        if pressed {
            self.deck_cue_press = None;
            if let Some(k) = at {
                let q = d.cues.get(k).copied().flatten();
                match (q, self.deck_del) {
                    (Some(_), true) => { d.set_cue(k, None); self.deck_del = false; self.buzz(8); act = Some(CueAct::Cleared(k)) }
                    // the cue being set, tapped: done with it
                    (Some(_), false) if editing == Some(k) => { self.deck_cue_edit = None; self.buzz(4); act = Some(CueAct::Done(k)) }
                    (Some(_), false) => {
                        // another cue: it plays, and the one being set is let go; held, this one is set
                        self.deck_cue_edit = None;
                        self.deck_cue_press = Some((k, now));
                        act = Some(CueAct::Play(k));
                    }
                    (None, false) if !d.sample.is_empty() => { d.set_cue(k, Some((d.start, d.len))); self.buzz(4); act = Some(CueAct::Kept(k)) }
                    _ => {}
                }
            }
        }
        // held long enough on the pad it came down on: that cue's own settings, latched
        if let Some((k, t0)) = self.deck_cue_press {
            if !held || at != Some(k) { self.deck_cue_press = None }
            else if now - t0 >= CUE_HOLD {
                self.deck_cue_press = None;
                self.deck_cue_edit = Some((id, k));
                self.buzz(14);
                act = Some(CueAct::Edit(k));
            } else { ui.ctx().request_repaint() }
        }
        let editing = self.deck_cue_edit.filter(|e| e.0 == id).map(|e| e.1);
        let p = ui.painter();
        for (k, &r) in rects.iter().enumerate() {
            let q = d.cues.get(k).copied().flatten();
            let down = held && at == Some(k);
            match q {
                Some(q) => {
                    let on = is_cue(d, &q);
                    p.rect_filled(r, 8.0, if on { pal().accent } else if down { pal().raise2 } else { pal().raise });
                    // the cue's loop, small
                    if let Some(pk) = pk {
                        let m = (r.width() - 8.0).max(1.0) as usize;
                        for i in 0..m {
                            let (t0, t1) = (q.0 + q.1 * i as f64 / m as f64, q.0 + q.1 * (i + 1) as f64 / m as f64);
                            let h = (pk.peak(t0, t1).min(1.0).sqrt() * 11.0).max(0.5);
                            let x = r.left() + 4.0 + i as f32 + 0.5;
                            p.line_segment([pos2(x, r.center().y + 5.0 - h), pos2(x, r.center().y + 5.0 + h)], Stroke::new(1.0, if on { alpha(pal().ink, 0.55) } else { pal().read }));
                        }
                    }
                    p.text(r.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, format!("{}", k + 1), FontId::proportional(11.0), if on { pal().ink } else { pal().fg });
                    // its own settings: a mark in the corner, and its pitch offset
                    let cm = d.cue_mods(k);
                    if cm.any() {
                        let c = r.right_top() + vec2(-7.0, 7.0);
                        p.circle_filled(c, 3.5, if on { pal().ink } else { pal().accent });
                        if let Some(s) = cm.semi.filter(|s| *s != 0.0) {
                            p.text(r.right_bottom() + vec2(-4.0, -2.0), Align2::RIGHT_BOTTOM, format!("{:+}", s as i32), FontId::proportional(10.5), if on { pal().ink } else { pal().accent });
                        }
                    }
                    if editing == Some(k) {
                        p.rect_stroke(r.expand(1.5), 9.0, Stroke::new(2.5, pal().hot), egui::StrokeKind::Outside);
                    }
                    if self.deck_cue_press.map_or(false, |(j, _)| j == k) && held {
                        // filling as it is held, toward its own settings
                        let f = ((now - self.deck_cue_press.unwrap().1) / CUE_HOLD).clamp(0.0, 1.0) as f32;
                        p.line_segment([r.left_bottom() + vec2(4.0, -3.0), r.left_bottom() + vec2(4.0 + (r.width() - 8.0) * f, -3.0)], Stroke::new(2.0, pal().hot));
                    }
                    if self.deck_del {
                        // armed: each set pad tinted, a cross in its corner
                        p.rect_filled(r, 8.0, alpha(pal().bad, 0.35));
                        p.rect_stroke(r, 8.0, Stroke::new(1.5, pal().bad), egui::StrokeKind::Inside);
                        let c = r.right_top() + vec2(-9.0, 9.0);
                        p.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], Stroke::new(1.6, pal().fg));
                        p.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], Stroke::new(1.6, pal().fg));
                    }
                }
                None => {
                    // an empty pad: a faint dashed outline, its number, a + (a tap keeps the loop there)
                    let qr = r.shrink(1.0);
                    let pts = vec![qr.left_top(), qr.right_top(), qr.right_bottom(), qr.left_bottom(), qr.left_top()];
                    if down && !self.deck_del { p.rect_filled(r, 8.0, pal().raise); }
                    p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, pal().line), 4.0, 4.0));
                    let ink = if d.sample.is_empty() || self.deck_del { pal().line } else { pal().caption };
                    p.text(r.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, format!("{}", k + 1), FontId::proportional(11.0), ink);
                    let c = r.center() + vec2(0.0, 3.0);
                    p.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], Stroke::new(1.5, ink));
                    p.line_segment([c - vec2(0.0, 5.0), c + vec2(0.0, 5.0)], Stroke::new(1.5, ink));
                }
            }
        }
        if held && at.is_some() { ui.ctx().request_repaint() }
        act
    }
    /// A roll asked for takes on the next edge of a slice (the finer of the old and new), so it lands in time; at once
    /// when the disc is stopped or a hand has it.
    fn roll_step(&mut self, w: &World, ci: usize, id: u32, d: &mut Deck) {
        let Some((pid, n)) = self.deck_roll_pending else { return };
        if pid != id { self.deck_roll_pending = None; return }
        if n == d.roll_n() { self.deck_roll_pending = None; return }
        let c = &w.cogs[ci];
        let stopped = w.clock.paused || c.w == 0.0 || w.deck_held.contains(&id);
        let grid = d.roll_n().max(n);
        let idx = w.deck_phase(ci).map(|ph| ((ph - ph.floor()) * grid).floor() as i64);
        let crossed = match idx { Some(i) => { let was = self.deck_roll_slice; self.deck_roll_slice = (id, grid, i); was.0 == id && was.1 == grid && was.2 != i } None => true };
        if stopped || crossed {
            d.roll = n;
            self.deck_roll_pending = None;
        }
    }
}

/// The pads' mode: cues or loop rolls, as a segmented switch. Some(the mode) when tapped to the other.
fn mode_switch(ui: &mut egui::Ui, roll: bool) -> Option<bool> {
    let (r, resp) = ui.allocate_exact_size(vec2(112.0, 24.0), egui::Sense::click());
    let p = ui.painter();
    p.rect_filled(r, 7.0, pal().raise);
    let half = r.width() / 2.0;
    let mut out = None;
    for (i, t) in ["CUE", "ROLL"].iter().enumerate() {
        let on = (i == 1) == roll;
        let h = Rect::from_min_size(pos2(r.left() + i as f32 * half, r.top()), vec2(half, r.height()));
        if on {
            p.rect_filled(h.shrink(1.0), 6.0, alpha(pal().accent, 0.18));
            p.rect_stroke(h.shrink(1.0), 6.0, Stroke::new(1.5, pal().accent), egui::StrokeKind::Inside);
        }
        p.text(h.center(), Align2::CENTER_CENTER, *t, FontId::proportional(11.0), if on { pal().accent } else { pal().caption });
        if resp.clicked() && !on && resp.interact_pointer_pos().map_or(false, |q| h.contains(q)) { out = Some(i == 1) }
    }
    out
}

/// How long a cue pad is held to set its own settings (seconds).
const CUE_HOLD: f64 = 0.45;
/// A knob's mark for a cue's own setting, top right: filled when the cue being set has its own here (`setting`
/// Some(true)); a ring when the cue playing has (not setting one).
fn cue_mark(ui: &egui::Ui, r: Rect, setting: Option<bool>, playing: bool) {
    let c = r.right_top() + vec2(-8.0, 8.0);
    match setting {
        Some(true) => { ui.painter().circle_filled(c, 4.0, pal().accent); }
        Some(false) => {}
        None if playing => { ui.painter().circle_stroke(c, 3.5, Stroke::new(1.5, pal().accent)); }
        None => {}
    }
}
fn is_cue(d: &Deck, q: &(f64, f64)) -> bool { (q.0 - d.start).abs() < 1e-6 && (q.1 - d.len).abs() < 1e-6 }
/// The deck sheet's widgets as the synth editor has them: an accent fill when on, wells otherwise.
fn deck_style(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.selection.bg_fill = pal().accent;
    v.selection.stroke = Stroke::new(1.0, pal().ink);
    v.widgets.inactive.weak_bg_fill = pal().line;
    v.widgets.inactive.bg_fill = pal().line;
    v.widgets.hovered.weak_bg_fill = pal().raise;
    v.widgets.active.weak_bg_fill = pal().raise2;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] { w.corner_radius = 8.into(); w.bg_stroke = Stroke::NONE; }
    v.extreme_bg_color = pal().deep;
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
}
/// A button with a drawn glyph.
fn glyph_btn(ui: &mut egui::Ui, size: egui::Vec2, enabled: bool, draw: impl FnOnce(&egui::Painter, Pos2, Color32)) -> egui::Response {
    let r = ui.add_enabled(enabled, egui::Button::new("").min_size(size));
    draw(ui.painter(), r.rect.center(), if enabled { pal().fg } else { pal().raise });
    r
}
fn arc_pts(c: Pos2, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let n = (((a1 - a0).abs() / 0.12).ceil() as usize).max(2);
    (0..=n).map(|k| { let a = a0 + (a1 - a0) * k as f32 / n as f32; c + vec2(a.cos(), a.sin()) * r }).collect()
}
/// What a finger did to a knob: where it turned it to (0 .. 1), a double tap (back to its default), a tap.
struct KnobOut { to: Option<f64>, reset: bool, rect: Rect }
/// A knob: the synth editor's own (its face, its drag: up to turn it up, a full sweep over KNOB_TRAVEL points, finer
/// as the finger strays sideways; a double tap resets), with ticks at marked places and a blue dot where the sound
/// has it now (`live`).
fn knob(ui: &mut egui::Ui, id: &str, wd: f32, label: &str, text: &str, n: f64, zero: f64, ticks: &[f32], live: Option<f64>) -> KnobOut {
    let (rect, resp) = ui.allocate_exact_size(vec2(wd, KNOB_H), egui::Sense::click_and_drag());
    let key = egui::Id::new(("deck-knob", id));
    let mut to = None;
    if resp.drag_started() {
        let x0 = resp.interact_pointer_pos().map_or(rect.center().x, |p| p.x);
        ui.data_mut(|m| m.insert_temp(key, (n, 0.0f64, x0)));
    }
    if resp.dragged() {
        if let Some((n0, mut acc, x0)) = ui.data(|m| m.get_temp::<(f64, f64, f32)>(key)) {
            let px = resp.interact_pointer_pos().map_or(x0, |p| p.x);
            let fine = 1.0 + (px - x0).abs() as f64 / KNOB_FINE;
            acc += -resp.drag_delta().y as f64 / (KNOB_TRAVEL * fine);
            ui.data_mut(|m| m.insert_temp(key, (n0, acc, x0)));
            to = Some((n0 + acc).clamp(0.0, 1.0));
        }
    }
    let mut tk: Vec<f32> = ticks.to_vec();
    if zero > 0.0 { tk.push(zero as f32) }
    knob_face(ui.painter(), rect, KnobFace { n: n as f32, zero: zero as f32, pressed: resp.is_pointer_button_down_on(), ring: None, ticks: &tk, live: live.map(|x| x as f32),
        label, label_col: pal().caption, value: text, value_col: pal().bright, value_y: 71.0 }, |_, _| {});
    KnobOut { to, reset: resp.double_clicked(), rect }
}
/// The speed: a needle from the top (stopped) out to n, as a speedometer reads, ×1 ticked each way; under it its
/// name and value, and a pill that sets the loop to one turn when there is a turn to set it to.
/// The speed: not a knob, a readout of the loop against the disc (×1.00 is the sample at its own speed), with a
/// button under it to make the loop one turn long (quiet when it already is). True when that was tapped.
fn speed_tile(ui: &mut egui::Ui, wd: f32, rate: f64, motor: bool, at_turn: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(wd, KNOB_H), egui::Sense::hover());
    let p = ui.painter().clone();
    let tile = Rect::from_min_max(rect.min + vec2(2.0, 2.0), pos2(rect.right() - 2.0, rect.top() + 50.0));
    p.rect_filled(tile, 8.0, pal().deep);
    p.text(pos2(tile.center().x, tile.top() + 9.0), Align2::CENTER_CENTER, "speed", FontId::proportional(10.0), pal().caption);
    let (big, sub) = if !motor { ("—".to_string(), "no motor") } else if rate.abs() < 1e-3 { ("×0".to_string(), "stopped") } else { (format!("×{:.2}", rate.abs()), if rate < 0.0 { "backwards" } else { "" }) };
    p.text(pos2(tile.center().x, tile.top() + 27.0), Align2::CENTER_CENTER, big, FontId::monospace(17.0), if rate.abs() < 1e-3 { pal().caption } else { pal().fg });
    if !sub.is_empty() { p.text(pos2(tile.center().x, tile.top() + 42.0), Align2::CENTER_CENTER, sub, FontId::proportional(9.5), pal().caption); }
    // = 1 turn
    let br = Rect::from_min_max(pos2(rect.left() + 2.0, tile.bottom() + 5.0), pos2(rect.right() - 2.0, rect.bottom() - 1.0));
    let live = motor && !at_turn;
    let resp = ui.interact(br, ui.scope_id().with("deck-1turn"), if live { egui::Sense::click() } else { egui::Sense::hover() });
    let down = resp.is_pointer_button_down_on();
    p.rect_filled(br, 8.0, if down { pal().raise2 } else if live { pal().raise } else { pal().line });
    if live { p.rect_stroke(br, 8.0, Stroke::new(1.0, alpha(pal().accent, 0.7)), egui::StrokeKind::Inside); }
    p.text(br.center(), Align2::CENTER_CENTER, if at_turn { "at 1 turn" } else { "= 1 turn" }, FontId::proportional(11.5), if live { pal().accent } else { pal().dim });
    resp.clicked()
}
const PI32: f32 = std::f32::consts::PI;
#[derive(Clone, Copy)]
enum Icon { Vinyl, Hold, Cw, Ccw, Lock(bool), Snap }
/// A toggle as a tile: its picture over its name, filled with the accent when on.
/// How a tile reads: a switch (on: the accent's outline and icon on a tint; off: dim), a segment of a choice (the
/// chosen one raised, an accent bar under it).
#[derive(Clone, Copy, PartialEq)]
enum Seg { One, Left, Right }
fn tog(ui: &mut egui::Ui, wd: f32, label: &str, on: bool, icon: Icon, seg: Seg) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(wd, 48.0), egui::Sense::click());
    let p = ui.painter();
    let round = match seg { Seg::One => egui::CornerRadius::same(8), Seg::Left => egui::CornerRadius { nw: 8, sw: 8, ne: 2, se: 2 }, Seg::Right => egui::CornerRadius { nw: 2, sw: 2, ne: 8, se: 8 } };
    let down = resp.is_pointer_button_down_on();
    let (fill, col, text) = match seg {
        Seg::One if on => (alpha(pal().accent, if down { 0.3 } else { 0.16 }), pal().accent, pal().accent),
        Seg::One => (if down { pal().raise } else { pal().line }, pal().caption, pal().caption),
        _ if on => (pal().raise2, pal().accent, pal().fg),
        _ => (if down { pal().raise } else { pal().line }, pal().caption, pal().caption),
    };
    p.rect_filled(r, round, fill);
    if seg == Seg::One && on { p.rect_stroke(r, round, Stroke::new(1.5, pal().accent), egui::StrokeKind::Inside); }
    if matches!(seg, Seg::Left | Seg::Right) && on { p.rect_filled(Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - 4.0), pos2(r.right() - 8.0, r.bottom() - 1.5)), 1.0, pal().accent); }
    let s = Stroke::new(1.8, col);
    let c = pos2(r.center().x, r.top() + 17.0);
    match icon {
        Icon::Vinyl => {
            // a record winding down
            p.circle_stroke(c, 9.0, s);
            p.circle_stroke(c, 5.0, Stroke::new(1.0, col));
            p.circle_filled(c, 1.8, col);
        }
        Icon::Hold => {
            // a slice played over and over
            for k in 0..3 {
                let x = c.x - 10.0 + k as f32 * 7.0;
                p.line_segment([pos2(x, c.y + 6.0), pos2(x + 6.0, c.y - 6.0)], s);
                p.line_segment([pos2(x + 6.0, c.y - 6.0), pos2(x + 6.0, c.y + 6.0)], Stroke::new(1.0, col));
            }
        }
        Icon::Cw | Icon::Ccw => {
            let cw = matches!(icon, Icon::Cw);
            let (a0, a1) = if cw { (-PI32 * 0.9, PI32 * 0.6) } else { (PI32 * 1.9, PI32 * 0.4) };
            p.add(egui::Shape::line(arc_pts(c, 8.0, a0, a1), s));
            let e = c + vec2(a1.cos(), a1.sin()) * 8.0;
            let t = if cw { vec2(-a1.sin(), a1.cos()) } else { vec2(a1.sin(), -a1.cos()) };
            let nrm = vec2(a1.cos(), a1.sin());
            p.add(egui::Shape::convex_polygon(vec![e + t * 5.0, e + nrm * 4.0, e - nrm * 4.0], col, Stroke::NONE));
        }
        Icon::Lock(shut) => {
            let b = Rect::from_center_size(c + vec2(0.0, 3.0), vec2(14.0, 10.0));
            p.rect_filled(b, 2.0, col);
            let sc = pos2(c.x + if shut { 0.0 } else { 5.0 }, b.top() - if shut { 0.0 } else { 3.0 });
            p.add(egui::Shape::line(arc_pts(sc, 4.5, PI32, PI32 * 2.0), s));
            p.line_segment([sc + vec2(-4.5, 0.0), sc + vec2(-4.5, if shut { 1.0 } else { 3.0 })], s);
            p.line_segment([sc + vec2(4.5, 0.0), sc + vec2(4.5, 1.0)], s);
        }
        Icon::Snap => {
            // a marker pulled onto a transient
            p.line_segment([pos2(c.x + 4.0, c.y - 9.0), pos2(c.x + 4.0, c.y + 9.0)], s);
            p.line_segment([pos2(c.x - 10.0, c.y), pos2(c.x + 1.0, c.y)], Stroke::new(1.5, col));
            p.add(egui::Shape::convex_polygon(vec![pos2(c.x + 2.0, c.y), pos2(c.x - 3.0, c.y - 4.0), pos2(c.x - 3.0, c.y + 4.0)], col, Stroke::NONE));
            p.line_segment([pos2(c.x - 10.0, c.y - 5.0), pos2(c.x - 10.0, c.y + 5.0)], Stroke::new(1.0, col));
        }
    }
    p.text(pos2(r.center().x, r.bottom() - 10.0), Align2::CENTER_CENTER, label, FontId::proportional(11.0), text);
    resp
}
/// A time nudged by a little each way about its readout (dragged, or typed): −10 −1 [readout] +1 +10 ms. Where it
/// went, inside lo .. hi.
/// |< or >|: a bar and a triangle pointing at it (to the transient before or after).
fn jump_glyph(p: &egui::Painter, c: Pos2, col: Color32, dir: f32) {
    let x = c.x + 5.0 * dir;
    p.line_segment([pos2(x, c.y - 6.0), pos2(x, c.y + 6.0)], Stroke::new(2.0, col));
    p.add(egui::Shape::convex_polygon(vec![pos2(x - 1.5 * dir, c.y), pos2(x - 10.0 * dir, c.y - 6.0), pos2(x - 10.0 * dir, c.y + 6.0)], col, Stroke::NONE));
}
/// A loop moved by its length: an arrow leaving a bracket (the loop) its way, dir −1 back, +1 on.
fn move_glyph(p: &egui::Painter, c: Pos2, col: Color32, dir: f32) {
    let st = Stroke::new(1.5, col);
    let (tail, head) = (c.x - 11.0 * dir, c.x + 11.0 * dir);
    let b = tail + 5.0 * dir;
    p.line_segment([pos2(tail, c.y - 6.0), pos2(tail, c.y + 6.0)], st);
    p.line_segment([pos2(b, c.y - 6.0), pos2(b, c.y + 6.0)], st);
    p.line_segment([pos2(b, c.y), pos2(head - 4.0 * dir, c.y)], Stroke::new(2.0, col));
    p.add(egui::Shape::convex_polygon(vec![pos2(head, c.y), pos2(head - 8.0 * dir, c.y - 5.0), pos2(head - 8.0 * dir, c.y + 5.0)], col, Stroke::NONE));
}
/// The filter's name and corner.
pub(super) fn filter_text(f: f64) -> String {
    if f.abs() < 0.005 { "off".into() } else if f < 0.0 { format!("LP {}", fmt_hz(lp_hz(f))) } else { format!("HP {}", fmt_hz(hp_hz(f))) }
}
fn lp_hz(f: f64) -> f64 { 20000.0 * (80f64 / 20000.0).powf(-f) }
fn hp_hz(f: f64) -> f64 { 20.0 * (10000f64 / 20.0).powf(f) }
/// What the filter and the isolator make of the spectrum, drawn: a picture (a two-pole response for the filter, the
/// three bands' levels crossing at 250 Hz and 2.5 kHz), not the DSP's exact curve.
fn tone_graph(ui: &mut egui::Ui, d: &Deck) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 8.0, pal().deep);
    let span = 1000f64.ln();
    let xf = |f: f64| rect.left() + rect.width() * ((f / 20.0).ln() / span).clamp(0.0, 1.0) as f32;
    let (top, bot) = (12.0, -30.0);
    let yd = |db: f64| rect.top() + 4.0 + (rect.height() - 8.0) * ((top - db.clamp(bot, top)) / (top - bot)) as f32;
    for f in [100.0, 1000.0, 10000.0] { let x = xf(f); p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, alpha(pal().line, 0.6))); }
    p.line_segment([pos2(rect.left(), yd(0.0)), pos2(rect.right(), yd(0.0))], Stroke::new(1.0, pal().raise));
    for (f, name) in [(250.0, "low · mid"), (2500.0, "mid · high")] {
        let x = xf(f);
        p.extend(egui::Shape::dashed_line(&[pos2(x, rect.top() + 4.0), pos2(x, rect.bottom() - 4.0)], Stroke::new(1.0, pal().dim), 3.0, 3.0));
        let _ = name;
    }
    let q = 0.707 + d.res * 4.0;
    let resp = |f: f64| -> f64 {
        let wl = 1.0 / (1.0 + (f / 250.0).powi(4));
        let wh = 1.0 / (1.0 + (2500.0 / f).powi(4));
        let wm = (1.0 - wl - wh).max(0.0);
        let g = |i: usize| if d.kill[i] { 0.0 } else { 10f64.powf(d.eq[i] / 20.0) };
        let mut h = wl * g(0) + wm * g(1) + wh * g(2);
        if d.filter.abs() >= 0.005 {
            let fc = if d.filter < 0.0 { lp_hz(d.filter) } else { hp_hz(d.filter) };
            let x = f / fc;
            let den = ((1.0 - x * x).powi(2) + (x / q).powi(2)).sqrt();
            h *= if d.filter < 0.0 { 1.0 / den } else { x * x / den };
        }
        20.0 * h.max(1e-6).log10()
    };
    let pts: Vec<Pos2> = (0..=160).map(|k| { let x = rect.left() + rect.width() * k as f32 / 160.0; let f = 20.0 * (((x - rect.left()) / rect.width()) as f64 * span).exp(); pos2(x, yd(resp(f))) }).collect();
    let floor = yd(bot);
    for w2 in pts.windows(2) {
        p.add(egui::Shape::convex_polygon(vec![w2[0], w2[1], pos2(w2[1].x, floor), pos2(w2[0].x, floor)], alpha(pal().accent, 0.15), Stroke::NONE));
    }
    p.add(egui::Shape::line(pts, Stroke::new(2.0, pal().accent)));
    let f = FontId::proportional(9.5);
    for (fr, name) in [(70.0, "LOW"), (800.0, "MID"), (7000.0, "HIGH")] { p.text(pos2(xf(fr), rect.bottom() - 4.0), Align2::CENTER_BOTTOM, name, f.clone(), pal().caption); }
    if d.filter.abs() >= 0.005 {
        let fc = if d.filter < 0.0 { lp_hz(d.filter) } else { hp_hz(d.filter) };
        p.text(pos2(xf(fc).clamp(rect.left() + 24.0, rect.right() - 24.0), rect.top() + 3.0), Align2::CENTER_TOP, filter_text(d.filter), f, pal().fg);
    }
}
fn fmt_t3(t: f64) -> String {
    if t >= 60.0 { format!("{}:{:06.3}", (t / 60.0) as u32, t % 60.0) } else { format!("{t:.3} s") }
}
/// The close-up's span: the loop, centred, with an eighth of its length each side (room for its handles).
fn detail_view(d: &Deck, _secs: f64) -> (f64, f64) {
    let pad = (d.len * 0.125).max(0.002);
    let (a, b) = (d.start - pad, d.start + d.len + pad);
    if b - a < 1e-3 { (0.0, 1.0) } else { (a, b) }
}
/// How long the close-up takes to glide to the loop (seconds, to about two thirds of the way).
const GLIDE: f64 = 0.08;
/// A hand's zoom of the close-up lasts this long after the fingers lift, then it goes back to following the loop.
const ZOOM_HOLD: f64 = 1.5;
/// The close-up's narrowest: a couple of milliseconds across the strip (a sample or so a point).
const ZOOM_MIN: f64 = 0.002;
fn fmt_span(s: f64) -> String { if s < 1.0 { format!("{:.1} ms", s * 1000.0) } else { fmt_t(s) } }
fn fmt_hz(f: f64) -> String { if f >= 1000.0 { format!("{:.1} kHz", f / 1000.0) } else { format!("{:.0} Hz", f) } }
fn fmt_t(t: f64) -> String {
    if t >= 60.0 { format!("{}:{:05.2}", (t / 60.0) as u32, t % 60.0) } else { format!("{t:.2} s") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fine_mip_range_is_exact() {
        for len in [1usize, 3, 7, 8, 9, 13, 64, 100, 1023, 4097] {
            let mut x = 0x1234_5678u32;
            let mut fine = Vec::with_capacity(len);
            for _ in 0..len {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                let a = (x >> 16) as i16;
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                let b = (x >> 16) as i16;
                fine.push([a.min(b), a.max(b)]);
            }
            let fine_mips = Arc::new(build_fine_mips(&fine));
            let pk = Peaks {
                secs: len as f64 * 0.001,
                bins: Arc::new(Vec::new()),
                onsets: Arc::new(Vec::new()),
                fine: Arc::new(fine),
                fine_dt: 0.001,
                fine_mips,
            };
            let mut s = 0xdead_beefu32;
            for _ in 0..200 {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let i = (s as usize) % len;
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let j = (s as usize) % len;
                let (a, b) = (i.min(j), i.max(j));
                let got = pk.fine_range_idx(a, b);
                let want = pk.fine[a..=b].iter().fold((i16::MAX, i16::MIN), |(lo, hi), m| (lo.min(m[0]), hi.max(m[1])));
                assert_eq!(got, want, "len={len} [{a}..={b}]");
            }
            // Also check full range and single elements at ends
            for (a, b) in [(0, len - 1), (0, 0), (len - 1, len - 1)] {
                let got = pk.fine_range_idx(a, b);
                let want = pk.fine[a..=b].iter().fold((i16::MAX, i16::MIN), |(lo, hi), m| (lo.min(m[0]), hi.max(m[1])));
                assert_eq!(got, want, "edge len={len} [{a}..={b}]");
            }
        }
    }
}

