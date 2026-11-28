//! The tooth grid: a global lock that keeps every rotating part's tooth count on one list of sizes, so any two cogs
//! that turn together, wherever they sit in a train, turn at a straight or triplet ratio of each other.
//!
//! Every cog has the same tooth pitch (`TOOTH`, 12 px of rim a tooth), so any two sizes mesh. The smallest size, the
//! base unit, is `BASE_TEETH` (6) teeth, and it is a subdivision of the bar: 1/32 by default, or 1/16 or 1/64. The
//! list is the base's straight doublings up to 2 bars (`MAX_BARS`: 1/32, 1/16, 1/8, 1/4, 1/2, 1 bar, 2 bars) and
//! their triplets, two thirds of each (base × 4/3, 8/3, 16/3, ...: 1/16T, 1/8T, 1/4T, ..., 4/3 bars), none smaller
//! than the base: with the 1/32 base, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384 teeth. So 1 bar is
//! 6 × 32 = 192 teeth at 1/32 (2 bars = 384), 384 at 1/64 (2 bars = 768), 96 at 1/16 (2 bars = 192): the base sets
//! how big everything is. Any two sizes stand at 2^k, 3·2^k or 2^k/3 of each other,
//! and a meshing train's speeds follow its tooth counts, so every speed ratio in a train is straight or triplet.
//!
//! The list is configurable (`Settings::grid_set`): straight and triplets (the default), straight only, or straight
//! and dotted (base × 1, 3/2, 2, 3, 4, 6, ...). A cog can be set free of the grid (`Cog::free`): it sizes at will, the
//! lock never quantises it, and held to the grid again it goes to its nearest size.
//!
//! A size's musical value is its share of the bar-sized cog (`n / bar_teeth`): a turn of it lasts that long at the
//! reference, a train whose motor turns at its own value (a bar-sized motor once a bar, a 1/8 motor eight times). What
//! a turn really lasts, with the motor where it is, is read from its speed on the tempo lock (`turn_bars`).

use crate::model::*;
use crate::solve::Contact;
use crate::world::World;

/// The teeth of the smallest size, the base unit, whatever subdivision it stands for.
pub const BASE_TEETH: f64 = 6.0;
/// The teeth of a whole-bar cog with the default 1/32 base.
pub const BAR_TEETH: f64 = 192.0;
/// The base units the lock offers, as the denominator of a bar.
pub const GRID_BASES: [f64; 3] = [16.0, 32.0, 64.0];
/// The largest ladder size, in bars (192 teeth at 1/16, 384 at 1/32, 768 at 1/64).
pub const MAX_BARS: f64 = 2.0;
/// The biggest cog off the grid (when ratio snap is off or a cog is free).
pub const MAX_TEETH: f64 = 240.0;

/// What turning the lock on (or changing its base) did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridReport {
    /// Cogs that took a new size: id, teeth before, teeth after.
    pub resized: Vec<(u32, f64, f64)>,
    /// The machine scaled by this, a change of base having changed every size (1: not scaled).
    pub scale: f64,
    /// The point it was scaled about.
    pub centre: (f64, f64),
    /// Cogs moved to keep their meshes: id and how far.
    pub moved: Vec<(u32, f64)>,
    /// Cogs no grid size fits without overlapping a neighbour or breaking a mesh: id and teeth, left as they were.
    pub unplaced: Vec<(u32, f64)>,
}
impl GridReport {
    /// The report in words, for the hint strip.
    pub fn text(&self) -> String {
        let mut s = if self.scale != 1.0 && self.scale != 0.0 {
            format!("global ratio snap: every size ×{}", if self.scale >= 1.0 { format!("{}", self.scale) } else { format!("1/{}", 1.0 / self.scale) })
        } else if self.resized.is_empty() { "global ratio snap on: every cog already on the ladder".to_string() } else {
            format!("global ratio snap on: {} cog{} resized", self.resized.len(), if self.resized.len() == 1 { "" } else { "s" })
        };
        if self.scale != 1.0 && self.scale != 0.0 && !self.resized.is_empty() {
            s += &format!(", {} more resized", self.resized.len());
        }
        if !self.moved.is_empty() {
            s += &format!(", {} moved to keep the meshes", self.moved.len());
        }
        if !self.unplaced.is_empty() {
            let ids: Vec<String> = self.unplaced.iter().map(|u| u.0.to_string()).collect();
            s += &format!(" · OFF THE LADDER, no size fits: cog {}", ids.join(", "));
        }
        s
    }
}

/// The size lists the lock offers (`Settings::grid_set`).
pub const GRID_SETS: [&str; 3] = ["straight + triplets", "straight", "straight + dotted"];

/// The multiples of the base on the grid, smallest first, up to `max_m`. Set 0, straight and triplets: 1, 4/3, 2,
/// 8/3, 4, ... (each doubling, and two thirds of each doubling above the base). Set 1, straight: 1, 2, 4, 8, ... Set 2,
/// straight and dotted: 1, 2, 3, 4, 6, 8, ... (each doubling and half as much again).
pub fn grid_multiples(max_m: f64, set: usize) -> Vec<f64> {
    let mut v = Vec::new();
    let mut p = 1.0;
    while p <= max_m {
        v.push(p);
        let other = match set {
            1 => None,
            2 => Some(p * 3.0 / 2.0),
            _ => Some(p * 4.0 / 3.0),
        };
        if let Some(o) = other.filter(|o| *o <= max_m) {
            v.push(o);
        }
        p *= 2.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}

/// A value of bars a turn as a note: "1/4", "1/8T" (triplet), "1/8." (dotted), "2 bars", "4/3 bars"; to two places
/// when it is none of these.
pub fn note_text(bars: f64) -> String {
    if !(bars > 0.0) || !bars.is_finite() {
        return "—".into();
    }
    let near = |a: f64, b: f64| (a / b - 1.0).abs() < 1e-6;
    if bars >= 1.0 - 1e-9 {
        let r = bars.round();
        if near(bars, r) {
            return if r == 1.0 { "1 bar".into() } else { format!("{r} bars") };
        }
        for d in [2.0, 3.0, 4.0, 6.0, 8.0] {
            let n = (bars * d).round();
            if near(bars, n / d) {
                return format!("{n}/{d} bars");
            }
        }
        return format!("{bars:.2} bars");
    }
    for k in 0..=9 {
        let d = 2f64.powi(k);
        if near(bars, 1.0 / d) {
            return format!("1/{d}");
        }
        if near(bars, 2.0 / (3.0 * d)) {
            return format!("1/{d}T");
        }
        if near(bars, 3.0 / (2.0 * d)) && k >= 1 {
            return format!("1/{d}.");
        }
    }
    for d in [3.0, 6.0, 12.0, 24.0, 48.0, 96.0, 192.0] {
        let n = (bars * d).round();
        if n >= 1.0 && near(bars, n / d) {
            return format!("{n}/{d}");
        }
    }
    format!("{bars:.3} bar")
}

impl World {
    /// Global ratio snap (the tooth grid lock): every rotating part is held to the universal size ladder.
    pub fn grid_on(&self) -> bool {
        self.s.grid != 0.0
    }
    /// Per-resize ratio snap: resizing snaps to the universal size ladder without quantising untouched cogs.
    pub fn ratios_on(&self) -> bool {
        self.s.ratios != 0.0
    }
    /// Whether either per-resize ratio snap or global ratio snap is active.
    pub fn snap_on(&self) -> bool {
        self.ratios_on() || self.grid_on()
    }
    /// The base unit as a denominator of the bar (32: the 1/32 size), one the ladder offers.
    pub fn grid_base(&self) -> f64 {
        if GRID_BASES.contains(&self.s.grid_base) { self.s.grid_base } else { 32.0 }
    }
    /// The size list in use, an index of `GRID_SETS`.
    pub fn grid_set(&self) -> usize {
        let s = self.s.grid_set;
        if s >= 0.0 && (s as usize) < GRID_SETS.len() && s == s.trunc() { s as usize } else { 0 }
    }
    /// Whether cog c is held by the global lock: global ratio snap is on and the cog is not free of it.
    pub fn grid_holds(&self, c: usize) -> bool {
        self.grid_on() && !self.cogs[c].free
    }
    /// Whether resizing cog c snaps to the universal size ladder (either ratio snap or global lock on, and not free).
    pub fn snap_holds(&self, c: usize) -> bool {
        self.snap_on() && !self.cogs[c].free
    }
    /// The base unit's teeth (always `BASE_TEETH`).
    pub fn grid_unit(&self) -> f64 {
        BASE_TEETH
    }
    /// The teeth of a whole-bar cog with this base: 192 at 1/32.
    pub fn bar_teeth(&self) -> f64 {
        BASE_TEETH * self.grid_base()
    }
    /// The most teeth a cog may have: 2 bars on the ladder when ratio snap or global lock is on (192 at 1/16,
    /// 384 at 1/32, 768 at 1/64), or `MAX_TEETH` (240) when off.
    pub fn max_teeth(&self) -> f64 {
        if self.snap_on() { MAX_BARS * self.bar_teeth() } else { MAX_TEETH }
    }
    /// The fewest teeth cog c may have: a disc needs room for its rings (12), a plain cog 6 (the base).
    pub fn min_teeth(&self, c: usize) -> f64 {
        if self.cogs[c].track.is_some() { 12.0 } else { 6.0 }
    }
    /// A new part's size with the lock on, as a musical value: a disc a quarter, a cog or motor a sixteenth (with the
    /// 1/32 base: 48 and 12 teeth, as without the lock).
    pub fn grid_new_size(&self, disc: bool) -> f64 {
        let n = self.bar_teeth() / if disc { 4.0 } else { 16.0 };
        self.grid_snap(n, if disc { 12.0 } else { 6.0 })
    }
    /// Every grid size from `min` teeth up to 2 bars (`MAX_BARS * bar_teeth()`), smallest first.
    pub fn grid_sizes(&self, min: f64) -> Vec<f64> {
        let u = self.grid_unit();
        let max = MAX_BARS * self.bar_teeth();
        grid_multiples(max / u, self.grid_set()).into_iter().map(|m| m * u).filter(|n| (n - n.round()).abs() < 1e-9 && *n >= min - 1e-9).map(f64::round).collect()
    }
    /// The size cog c's axle holds it to: cogs on one axle turn together, so for every speed in a train to stay a
    /// straight or triplet ratio of every other, cogs sharing an axle keep to one family of sizes (a power of two
    /// apart: 12 with 24 or 48, not with 16). Some other held cog on c's axle, on the grid, sets it.
    pub fn axle_ref(&self, c: usize) -> Option<f64> {
        let (x, y) = (self.cogs[c].x, self.cogs[c].y);
        self.stack_at(x, y).filter(|&o| o != c && !self.cogs[o].free && self.on_grid(self.cogs[o].n)).map(|o| self.cogs[o].n).next()
    }
    /// The grid sizes cog c may take: from its least to 2 bars, of its axle's family.
    pub fn grid_sizes_for(&self, c: usize) -> Vec<f64> {
        let r = self.axle_ref(c);
        self.grid_sizes(self.min_teeth(c)).into_iter().filter(|m| r.map_or(true, |r| {
            let l = (m / r).log2();
            (l - l.round()).abs() < 1e-9
        })).collect()
    }
    /// The size nearest n that cog c may take (n itself when none may be).
    pub fn grid_snap_for(&self, c: usize, n: f64) -> f64 {
        let ok = self.grid_sizes_for(c);
        let n = n.max(1.0);
        ok.iter().copied().fold(None, |b: Option<f64>, m| match b { Some(b) if (b / n).ln().abs() <= (m / n).ln().abs() => Some(b), _ => Some(m) }).unwrap_or(n)
    }
    /// Whether n teeth is a grid size.
    pub fn on_grid(&self, n: f64) -> bool {
        self.grid_sizes(0.0).iter().any(|m| *m == n)
    }
    /// The grid size nearest n (by ratio), from `min` teeth up.
    pub fn grid_snap(&self, n: f64, min: f64) -> f64 {
        let ok = self.grid_sizes(min);
        let n = n.max(1.0);
        ok.iter().copied().fold(ok[0], |b, m| if (m / n).ln().abs() < (b / n).ln().abs() { m } else { b })
    }
    /// What a turn of cog c is worth, in bars: from its speed when its train runs on the tempo lock, else its size at
    /// the reference.
    pub fn turn_bars(&self, c: usize) -> f64 {
        let cg = &self.cogs[c];
        let rpm = cg.w.abs() * 60.0 / TAU;
        if self.s.bpm > 0.0 && self.s.beats > 0.0 && cg.driver.is_some() && !cg.jam && rpm > 1e-9 {
            let d = cg.driver.unwrap();
            if self.cogs[d].motor.map_or(false, |m| m.revs != 0.0) {
                return self.s.bpm / (self.s.beats * rpm);
            }
        }
        cg.n / self.bar_teeth()
    }
    /// What cog c's size stands for, in bars: its share of the bar-sized cog.
    pub fn size_bars(&self, c: usize) -> f64 {
        self.cogs[c].n / self.bar_teeth()
    }
    /// Whether cog c's turn is read from the tempo (else from its size).
    pub fn turn_timed(&self, c: usize) -> bool {
        let cg = &self.cogs[c];
        self.s.bpm > 0.0 && cg.driver.is_some() && !cg.jam && cg.w != 0.0 && cg.driver.map_or(false, |d| self.cogs[d].motor.map_or(false, |m| m.revs != 0.0))
    }

    fn contact_pairs(&self) -> Vec<(u32, u32, bool)> {
        let n = self.cogs.len();
        let mut v = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                match self.contact(i, j) {
                    Some(Contact::Axle) => v.push((self.cogs[i].id, self.cogs[j].id, true)),
                    Some(Contact::Mesh) => v.push((self.cogs[i].id, self.cogs[j].id, false)),
                    _ => {}
                }
            }
        }
        v
    }
    fn jammed(&self) -> Vec<u32> {
        self.cogs.iter().filter(|c| c.jam).map(|c| c.id).collect()
    }

    /// Turn the tooth grid on (or re-fit it after a change of base): every rotating part (cogs, motors, discs,
    /// decks: all of them turn and mesh) goes to its nearest grid size, the train's root outwards so each cog is
    /// resized against the cog it is driven from. Resizing keeps the meshes as a resize by hand does: the cog moves
    /// along the line to the cog it hangs from, and what meshes beyond it rides along, teeth interlocked again. A size
    /// is taken only if afterwards nothing overlaps that did not, every mesh and axle holds, no new contact is made
    /// and exactly the cogs that were jammed are jammed; else the next nearest size is tried, and a cog no size fits
    /// is left as it was and reported.
    pub fn grid_lock(&mut self) -> GridReport {
        self.grid_lock_from(self.grid_base())
    }
    /// The lock on with base `base`, from a machine sized for base `from` (the base it had, when the lock was on):
    /// a change of base first scales the machine by new / old, every size keeping its musical value (World::grid_scale),
    /// then quantises as `grid_lock` does.
    pub fn grid_lock_from(&mut self, from: f64) -> GridReport {
        let start: Vec<(u32, f64, f64)> = self.cogs.iter().map(|c| (c.id, c.x, c.y)).collect();
        self.s.grid = 1.0;
        self.s.grid_base = self.grid_base();
        let f = if GRID_BASES.contains(&from) { self.grid_base() / from } else { 1.0 };
        let centre = if f != 1.0 { self.grid_scale(f) } else { (0.0, 0.0) };
        self.solve();
        let mut rep = GridReport { scale: f, centre, ..Default::default() };
        // the order: from each motor outwards over meshes and axles, then the rest
        let n = self.cogs.len();
        let mut order: Vec<usize> = Vec::new();
        let mut seen = vec![false; n];
        let roots: Vec<usize> = (0..n).filter(|&c| self.cogs[c].motor.is_some()).chain(0..n).collect();
        for r in roots {
            if seen[r] {
                continue;
            }
            seen[r] = true;
            let mut q = vec![r];
            let mut i = 0;
            while i < q.len() {
                let a = q[i];
                for b in 0..n {
                    if !seen[b] && matches!(self.contact(a, b), Some(Contact::Axle | Contact::Mesh)) {
                        seen[b] = true;
                        q.push(b);
                    }
                }
                i += 1;
            }
            order.extend(q);
        }
        for c in order {
            if !self.cogs[c].free {
                self.grid_fit(c, &mut rep);
            }
        }
        for (id, x, y) in start {
            if let Some(c) = self.cog(id) {
                // a scaled machine: how far each moved beyond the scaling
                let (cx, cy) = centre;
                let (ex, ey) = if f != 1.0 { (cx + (x - cx) * f, cy + (y - cy) * f) } else { (x, y) };
                let d = hypot(c.x - ex, c.y - ey);
                if d > 1e-6 {
                    rep.moved.push((id, d));
                }
            }
        }
        self.solve();
        rep
    }
    /// Put cog c on its nearest grid size that fits (see `grid_lock`), or report it.
    fn grid_fit(&mut self, c: usize, rep: &mut GridReport) {
        let was = self.cogs[c].n;
        let mut cand = self.grid_sizes_for(c);
        if cand.contains(&was) {
            return;
        }
        cand.sort_by(|a, b| (a / was).ln().abs().partial_cmp(&(b / was).ln().abs()).unwrap());
        let pairs = self.contact_pairs();
        let jams = self.jammed();
        let over = self.overlaps();
        let keep = self.clone_parts();
        for m in cand {
            let g = self.resizer(c);
            g.set(self, m);
            if self.overlaps() <= over && self.contact_pairs() == pairs && self.jammed() == jams {
                rep.resized.push((self.cogs[c].id, was, m));
                return;
            }
            self.restore_parts(&keep);
        }
        rep.unplaced.push((self.cogs[c].id, was));
    }
    /// Free cog c of the grid, or hold it to the grid again: held again with the lock on, it goes to its nearest grid
    /// size that fits, as turning the lock on would put it (or is reported). Free, it keeps its size.
    pub fn set_free(&mut self, c: usize, free: bool) -> GridReport {
        let start = (self.cogs[c].x, self.cogs[c].y);
        self.cogs[c].free = free;
        let mut rep = GridReport { scale: 1.0, ..Default::default() };
        if !free && self.grid_on() {
            self.solve();
            self.grid_fit(c, &mut rep);
            let d = hypot(self.cogs[c].x - start.0, self.cogs[c].y - start.1);
            if d > 1e-6 {
                rep.moved.push((self.cogs[c].id, d));
            }
        }
        self.solve();
        rep
    }
    /// Scale the machine by f about the middle of its cogs: every cog's place and teeth (so every mesh and axle holds
    /// and nothing that was clear overlaps), the arms on them, and where everything else stands (pads, readers,
    /// strings, spheres and their balls, fx areas with their reach) without changing their own sizes, so a string
    /// keeps its pitch and a pad its sound. The teeth are interlocked again along every mesh from each train's root.
    /// Returns the middle it scaled about.
    pub fn grid_scale(&mut self, f: f64) -> (f64, f64) {
        if self.cogs.is_empty() {
            return (0.0, 0.0);
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for c in &self.cogs {
            x0 = x0.min(c.x);
            y0 = y0.min(c.y);
            x1 = x1.max(c.x);
            y1 = y1.max(c.y);
        }
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let at = |x: f64, y: f64| (cx + (x - cx) * f, cy + (y - cy) * f);
        // a part with two ends moves by its middle, its length kept
        let mid = |x1: &mut f64, y1: &mut f64, x2: &mut f64, y2: &mut f64| {
            let (mx, my) = ((*x1 + *x2) / 2.0, (*y1 + *y2) / 2.0);
            let (nx, ny) = at(mx, my);
            *x1 += nx - mx;
            *x2 += nx - mx;
            *y1 += ny - my;
            *y2 += ny - my;
        };
        for c in &mut self.cogs {
            (c.x, c.y) = at(c.x, c.y);
            c.n = (c.n * f).round().max(1.0);
        }
        for a in &mut self.arms {
            a.r0 *= f;
            a.len *= f;
        }
        for p in &mut self.pads {
            (p.x, p.y) = at(p.x, p.y);
        }
        for r in &mut self.readers {
            if r.seat.is_none() {
                mid(&mut r.x1, &mut r.y1, &mut r.x2, &mut r.y2);
            }
        }
        for s in &mut self.strings {
            mid(&mut s.x1, &mut s.y1, &mut s.x2, &mut s.y2);
        }
        for p in &mut self.pits {
            let (nx, ny) = at(p.x, p.y);
            let (dx, dy) = (nx - p.x, ny - p.y);
            p.x = nx;
            p.y = ny;
            for b in &mut p.balls {
                b.x += dx;
                b.y += dy;
                for t in b.trail.iter_mut() {
                    t[1] += dx;
                    t[2] += dy;
                }
            }
        }
        for o in &mut self.fields {
            (o.x, o.y) = at(o.x, o.y);
            o.r *= f;
        }
        for o in &mut self.lfos {
            (o.x, o.y) = at(o.x, o.y);
            o.r *= f;
        }
        self.solve();
        self.interlock_all();
        (cx, cy)
    }
    /// Every mesh's teeth set between each other again, from each train's root (its motor) outwards.
    pub fn interlock_all(&mut self) {
        let n = self.cogs.len();
        let mut seen = vec![false; n];
        let roots: Vec<usize> = (0..n).filter(|&c| self.cogs[c].motor.is_some()).chain(0..n).collect();
        for r in roots {
            if seen[r] {
                continue;
            }
            seen[r] = true;
            let mut q = vec![r];
            let mut i = 0;
            while i < q.len() {
                let a = q[i];
                for b in 0..n {
                    if seen[b] {
                        continue;
                    }
                    match self.contact(a, b) {
                        Some(Contact::Mesh) => {
                            let pa = self.cogs[a].clone();
                            crate::solve::interlock(&mut self.cogs[b], &pa);
                        }
                        Some(Contact::Axle) => {}
                        _ => continue,
                    }
                    seen[b] = true;
                    q.push(b);
                }
                i += 1;
            }
        }
    }
    /// Turn the lock off: sizes stay; resizing goes back to the free (or ratio-snapped) sizes.
    pub fn grid_unlock(&mut self) {
        self.s.grid = 0.0;
    }

    /// The cogs' places, sizes and teeth and the readers' places, to put back a size that was tried and refused.
    fn clone_parts(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<[f64; 4]>) {
        (self.cogs.iter().map(|c| (c.x, c.y, c.n, c.tooth)).collect(), self.readers.iter().map(|r| [r.x1, r.y1, r.x2, r.y2]).collect())
    }
    fn restore_parts(&mut self, k: &(Vec<(f64, f64, f64, f64)>, Vec<[f64; 4]>)) {
        for (c, p) in self.cogs.iter_mut().zip(&k.0) {
            c.x = p.0;
            c.y = p.1;
            c.n = p.2;
            c.tooth = p.3;
        }
        for (r, p) in self.readers.iter_mut().zip(&k.1) {
            r.x1 = p[0];
            r.y1 = p[1];
            r.x2 = p[2];
            r.y2 = p[3];
        }
        self.solve();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_and_notes() {
        let mut w = World::from_str(r#"{"cogs":[]}"#).unwrap();
        assert_eq!(w.max_teeth(), MAX_TEETH);
        w.s.grid = 1.0;
        assert_eq!(w.grid_sizes(6.0), vec![6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0]);
        assert_eq!(w.max_teeth(), 384.0);
        w.s.grid_base = 16.0;
        assert_eq!(w.bar_teeth(), 96.0);
        assert_eq!(w.max_teeth(), 192.0);
        assert_eq!(w.grid_sizes(6.0), vec![6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0]);
        w.s.grid_base = 64.0;
        assert_eq!(w.bar_teeth(), 384.0);
        assert_eq!(w.max_teeth(), 768.0);
        assert_eq!(w.grid_sizes(6.0), vec![6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0, 512.0, 768.0]);
        assert_eq!(w.grid_snap(50.0, 6.0), 48.0);
        assert_eq!(w.grid_snap(14.0, 12.0), 16.0);
        assert_eq!(note_text(48.0 / BAR_TEETH), "1/4");
        assert_eq!(note_text(16.0 / BAR_TEETH), "1/8T");
        assert_eq!(w.grid_new_size(true), 96.0);
        assert_eq!(note_text(1.0), "1 bar");
        assert_eq!(note_text(2.0), "2 bars");
        assert_eq!(note_text(3.0 / 16.0), "1/8.");
        assert_eq!(note_text(4.0 / 3.0), "4/3 bars");
        assert_eq!(note_text(3.0 / 2.0), "3/2 bars");
    }
    #[test]
    fn ratio_snap_uses_universal_ladder_and_handles_blockers() {
        let r = |n: f64| n * TOOTH / TAU;
        // Anchor = 85t (off-ladder): ratio snap still reaches every ladder size 6..=384 (2 bars at 1/32)
        let mut w = World::from_str(&format!(
            r#"{{"S":{{"ratios":1,"grid":0}},"cogs":[
                {{"id":1,"x":0,"y":0,"n":85,"motor":{{"rpm":30,"revs":1}},"layer":0,"th":0,"th0":0,"tooth":0,"track":null}},
                {{"id":2,"x":{},"y":0,"n":85,"motor":null,"layer":0,"th":0,"th0":0,"tooth":0,"track":null}}
            ]}}"#,
            r(85.0) + r(85.0)
        )).unwrap();
        w.solve();
        let mut seen = Vec::new();
        for raw in 6..=400 {
            let g = w.resizer(1);
            w.set_teeth(&g, raw as f64);
            let n = w.cogs[1].n;
            if !seen.contains(&n) {
                seen.push(n);
            }
        }
        assert_eq!(seen, vec![6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0, 384.0]);
        // Free cog / ratio-snap-off stays clamped at MAX_TEETH (240)
        w.cogs[1].free = true;
        let g = w.resizer(1);
        w.set_teeth(&g, 500.0);
        assert_eq!(w.cogs[1].n, MAX_TEETH);
        w.cogs[1].free = false;
        w.s.ratios = 0.0;
        let g = w.resizer(1);
        w.set_teeth(&g, 500.0);
        assert_eq!(w.cogs[1].n, MAX_TEETH);

        // Blocked resize reports the blocking cog id instead of failing silently
        let mut w2 = World::from_str(&format!(
            r#"{{"S":{{"ratios":1,"grid":0}},"cogs":[
                {{"id":1,"x":0,"y":0,"n":24,"motor":{{"rpm":30,"revs":1}},"layer":0,"th":0,"th0":0,"tooth":0,"track":null}},
                {{"id":2,"x":{},"y":0,"n":48,"motor":null,"layer":0,"th":0,"th0":0,"tooth":0,"track":null}},
                {{"id":9,"x":{},"y":0,"n":12,"motor":null,"layer":0,"th":0,"th0":0,"tooth":0,"track":null}}
            ]}}"#,
            r(24.0) + r(48.0),
            r(24.0) + 2.0 * r(48.0) + r(12.0) + 6.0
        )).unwrap();
        w2.solve();
        let g = w2.resizer(1);
        let res = w2.set_teeth_info(&g, 64.0);
        assert_eq!(res, crate::ResizeResult::Blocked { wanted: 64.0, by: Some(9) });
        assert_eq!(w2.cogs[1].n, 48.0);
    }
}
