//! The tooth grid's lock from the stage: turning it on (or changing its base) quantises the machine in one undoable
//! step and says what it did; a cog no grid size fits is named and selected, so it is seen.

use super::*;
use cogs_sim::GridReport;

impl Stage {
    /// Set per-resize ratio snap on or off in one undoable step. Turning ratio snap off while global ratio snap is on
    /// unlocks global ratio snap too so the two settings stay coherent.
    pub fn set_ratios(&mut self, w: &mut World, on: bool) {
        if self.edits.pending.is_some() && self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        let was_global = w.grid_on();
        w.s.ratios = if on { 1.0 } else { 0.0 };
        if !on && was_global {
            w.grid_unlock();
        }
        if self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        let msg = if on {
            format!("ratio snap on: resizing snaps to the 1/{} ladder", w.grid_base())
        } else if was_global {
            "ratio snap off (global lock off): sizes stay, resizing is free".into()
        } else {
            "ratio snap off: resizing is free".into()
        };
        self.say(msg, false);
    }
    /// Set global ratio snap (the tooth grid lock) and base unit (a bar's denominator: 16, 32 or 64). Turning it on,
    /// or changing the base while it is on, puts every rotating part on the ladder (World::grid_lock); turning it off
    /// leaves the sizes. Either is one step of undo of its own.
    pub fn set_grid(&mut self, w: &mut World, on: bool, base: f64) -> Option<GridReport> {
        let set = w.s.grid_set;
        self.set_grid_with(w, on, base, set)
    }
    /// `set_grid` with the size list too (an index of cogs_sim::grid::GRID_SETS); a new list with the lock on
    /// quantises again.
    pub fn set_grid_with(&mut self, w: &mut World, on: bool, base: f64, set: f64) -> Option<GridReport> {
        // what was pending is a step of its own
        if self.edits.pending.is_some() && self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        let (was_on, from) = (w.grid_on(), w.grid_base());
        w.s.grid_base = base;
        w.s.grid_set = set;
        if on {
            w.s.ratios = 1.0;
        }
        // a change of base with the lock on rescales the machine; turning it on quantises what is there
        let rep = if on { Some(w.grid_lock_from(if was_on { from } else { base })) } else { w.grid_unlock(); None };
        // the camera scales with the machine, so the picture stays put
        if let Some(r) = rep.as_ref().filter(|r| r.scale != 1.0 && r.scale > 0.0) {
            let (cx, cy) = r.centre;
            w.view.x = cx + (w.view.x - cx) * r.scale;
            w.view.y = cy + (w.view.y - cy) * r.scale;
            w.s.zoom /= r.scale;
            self.fly = None;
        }
        if self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        match &rep {
            Some(r) => {
                // a part left off the ladder stays in view: selected, the strip naming it for longer
                if let Some(u) = r.unplaced.first() {
                    self.sel = Some(Sel::Cog(u.0));
                    self.readout = Some((r.text(), self.now + 6.0));
                    self.readout_held = false;
                } else {
                    self.say(r.text(), false);
                }
            }
            None => {
                let msg = if w.ratios_on() {
                    "global ratio snap off: sizes stay, ratio snap still on"
                } else {
                    "global ratio snap off: sizes stay, resizing is free"
                };
                self.say(msg.into(), false);
            }
        }
        rep
    }
    /// Free cog `id` of ratio snap and the global lock, or hold it to the ladder again (with global on: onto its
    /// nearest ladder size that fits, or reported and selected): one step of undo.
    pub fn set_cog_free(&mut self, w: &mut World, id: u32, free: bool) -> Option<GridReport> {
        let ci = w.cog_ix(id)?;
        if self.edits.pending.is_some() && self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        let rep = w.set_free(ci, free);
        if self.edits.commit(w) {
            self.out.push(StageOut::Changed);
        }
        let text = if free {
            format!("cog {id} free of ratio snap: any size")
        } else if !w.grid_on() {
            format!("cog {id} held to ratio snap")
        } else if let Some(u) = rep.unplaced.first() {
            format!("cog {id} held, but OFF THE LADDER: no size fits at {} teeth", u.1)
        } else if let Some(r) = rep.resized.first() {
            format!("cog {id} snapped to ladder: {} -> {} teeth (size {})", r.1, r.2, cogs_sim::note_text(w.size_bars(ci)))
        } else {
            format!("cog {id} held to ratio snap: already on the ladder")
        };
        self.readout = Some((text, self.now + if rep.unplaced.is_empty() { 1.8 } else { 6.0 }));
        self.readout_held = false;
        Some(rep)
    }
}
