//! Granular ground (#521): sand and snow that pour and slump. A deterministic cellular
//! automaton over the material grid, like `tt_sim::liquid` but for solids.
//!
//! - Materials with the `GRANULAR` flag are grains. Each holds an angle of repose: snow
//!   stands at 45° (it slides one across per one down), `LOOSE` grains (sand) at about 27°
//!   (two across per one down).
//! - Only **awake** grains are processed ([`Terrain::wake_grains`]), bottom-up then left to
//!   right (the order is the determinism contract, and it lets a column fall in one pass),
//!   at most `budget` a step. A grain that can't move goes back to sleep.
//! - A grain falls up to [`FALL`] px into air or liquid below it (sinking through water and
//!   lava, which rise in its place); else it slides diagonally down a side where the slope is
//!   steeper than its repose, the side tried first alternating with the step's parity. Every
//!   move goes down, so every pour comes to rest.
//! - A grain that moved wakes the grains that may follow it: those above and beside where it
//!   was.
//!
//! Edits wake grains: `tt-sim` wakes the region round every crater, paint and landing, and
//! [`Terrain::settle_grains`] lets map generators start maps at rest.

use crate::{AffectedRegion, MaterialFlags, Terrain};
use alloc::vec::Vec;
use tt_proto::MaterialId;

/// Most pixels a grain falls in one move.
pub const FALL: i32 = 2;
/// Moves a grain makes in one step (so sand runs at up to about 180 px/s at 60 steps a
/// second, yet still reads as a flow).
pub const MOVES: u32 = 3;

/// What one step did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrainStep {
    /// Grains that moved.
    pub moved: u32,
    /// Liquid pixels a sinking grain pushed up, for the liquid automaton to wake.
    pub displaced: Vec<(i32, i32)>,
    /// Where grains fell or slid, a sample (at most one per 8 × 8 cell a step), for
    /// presentation to pour streams of grains from.
    pub streams: Vec<(i32, i32)>,
}

fn key(x: i32, y: i32) -> (u32, u32) {
    (u32::MAX - y as u32, x as u32)
}

impl Terrain {
    #[inline]
    fn grain_flags(&self, x: i32, y: i32) -> MaterialFlags {
        if self.in_bounds(x, y) {
            self.material_flags(self.material_at(x, y))
        } else if self.oob_solid(x, y) {
            MaterialFlags::SOLID
        } else {
            // Off the open edges a grain would fall out of the world: treat as solid, so
            // sand never pours off the map.
            MaterialFlags::SOLID
        }
    }

    /// `true` if a grain may move into `(x, y)`: air or liquid, in bounds.
    #[inline]
    fn grain_open(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y) && !self.grain_flags(x, y).intersects(MaterialFlags::SOLID)
    }

    #[inline]
    fn is_air_px(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y) && self.material_at(x, y) == MaterialId::AIR
    }

    /// `true` if `(x, y)` is a grain.
    #[inline]
    pub fn is_grain(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y) && self.grain_flags(x, y).contains(MaterialFlags::GRANULAR)
    }

    /// Where the grain at `(x, y)` would go, if anywhere.
    fn grain_target(&self, x: i32, y: i32, loose: bool, parity: bool) -> Option<(i32, i32)> {
        if self.grain_open(x, y + 1) {
            let mut ny = y + 1;
            while ny - y < FALL && self.grain_open(x, ny + 1) {
                ny += 1;
            }
            return Some((x, ny));
        }
        let sides = if parity { [1, -1] } else { [-1, 1] };
        // Down a slope steeper than 45°: one across, one down, past the side cell.
        for s in sides {
            if self.is_air_px(x + s, y) && self.grain_open(x + s, y + 1) {
                return Some((x + s, y + 1));
            }
        }
        // Loose grains also go down slopes steeper than 1 in 2.
        if loose {
            for s in sides {
                if self.is_air_px(x + s, y)
                    && self.is_air_px(x + 2 * s, y)
                    && self.grain_open(x + 2 * s, y + 1)
                {
                    return Some((x + 2 * s, y + 1));
                }
            }
        }
        None
    }

    /// `true` if the grain at `(x, y)` could move now.
    pub fn grain_can_move(&self, x: i32, y: i32) -> bool {
        if !self.is_grain(x, y) {
            return false;
        }
        let loose = self.grain_flags(x, y).contains(MaterialFlags::LOOSE);
        self.grain_target(x, y, loose, false).is_some()
    }

    /// Grains waiting to move.
    pub fn grains_awake(&self) -> usize {
        self.grains.len()
    }

    /// Wake the grains in `region` and a 2-px border that could move (after a crater, a
    /// paint, a landing).
    pub fn wake_grains(&mut self, region: AffectedRegion) {
        if region.is_empty() {
            return;
        }
        let (w, h) = (self.width() as i32, self.height() as i32);
        for y in (region.min.y - 2).max(0)..(region.max.y + 2).min(h) {
            for x in (region.min.x - 2).max(0)..(region.max.x + 2).min(w) {
                if self.grain_can_move(x, y) {
                    self.grains.insert(key(x, y));
                }
            }
        }
    }

    /// Wake whatever grains may follow a change at `(x, y)`: it and those above and beside.
    pub fn wake_grains_at(&mut self, x: i32, y: i32) {
        for dy in -1..=0 {
            for dx in -2..=2 {
                if self.is_grain(x + dx, y + dy) {
                    self.grains.insert(key(x + dx, y + dy));
                }
            }
        }
    }

    /// One step of the grain automaton: at most `budget` awake grains, bottom-up. `parity`
    /// picks the side tried first (alternate it step to step).
    pub fn step_grains(&mut self, budget: usize, parity: bool) -> GrainStep {
        self.step_grains_with(budget, parity, false)
    }

    /// [`Terrain::step_grains`]; with `to_rest`, each grain moves on until it rests (map
    /// generation: a slope resolves in a few passes rather than one pixel a step).
    fn step_grains_with(&mut self, budget: usize, parity: bool, to_rest: bool) -> GrainStep {
        let mut out = GrainStep::default();
        if self.grains.is_empty() {
            return out;
        }
        let mut batch = Vec::with_capacity(budget.min(self.grains.len()));
        while batch.len() < budget {
            match self.grains.pop_first() {
                Some(k) => batch.push(k),
                None => break,
            }
        }
        let mut woken: Vec<(u32, u32)> = Vec::new();
        let mut sampled: Vec<(i32, i32)> = Vec::new();
        for (ry, x) in batch {
            let (x, y) = (x as i32, (u32::MAX - ry) as i32);
            if !self.is_grain(x, y) {
                continue; // moved by a neighbour, or carved
            }
            let loose = self.grain_flags(x, y).contains(MaterialFlags::LOOSE);
            let Some((mut nx, mut ny)) = self.grain_target(x, y, loose, parity) else {
                continue;
            };
            let m = self.material_at(x, y);
            // Every move goes down, so this ends within the map's height.
            let moves = if to_rest { u32::MAX } else { MOVES };
            if moves > 1 {
                self.set(x, y, MaterialId::AIR);
                let mut n = 1;
                while n < moves {
                    let Some(next) = self.grain_target(nx, ny, loose, parity) else {
                        break;
                    };
                    (nx, ny) = next;
                    n += 1;
                }
                self.set(x, y, m);
            }
            let under = self.material_at(nx, ny);
            self.set(nx, ny, m);
            // A sinking grain trades places with the liquid it fell into.
            self.set(x, y, under);
            if under != MaterialId::AIR {
                out.displaced.push((x, y));
            }
            out.moved += 1;
            woken.push(key(nx, ny));
            for dy in -1..=0 {
                for dx in -2..=2 {
                    if self.is_grain(x + dx, y + dy) {
                        woken.push(key(x + dx, y + dy));
                    }
                }
            }
            let cell = (nx >> 3, ny >> 3);
            if !sampled.contains(&cell) && sampled.len() < 64 {
                sampled.push(cell);
                out.streams.push((nx, ny));
            }
        }
        self.grains.extend(woken);
        out
    }

    /// Run the automaton until every grain rests, or `max_steps` steps (map generators:
    /// maps start at rest). Wakes the whole map first. Returns the steps run.
    pub fn settle_grains(&mut self, max_steps: u32) -> u32 {
        let (w, h) = (self.width() as i32, self.height() as i32);
        // Only chunks holding anything can hold grains.
        for cy in 0..self.chunks_y() {
            for cx in 0..self.chunks_x() {
                if self.chunk(cx, cy).is_empty() {
                    continue;
                }
                let (x0, y0) = ((cx * crate::CHUNK) as i32, (cy * crate::CHUNK) as i32);
                for y in y0..(y0 + crate::CHUNK as i32).min(h) {
                    for x in x0..(x0 + crate::CHUNK as i32).min(w) {
                        if self.grain_can_move(x, y) {
                            self.grains.insert(key(x, y));
                        }
                    }
                }
            }
        }
        let mut steps = 0;
        while !self.grains.is_empty() && steps < max_steps {
            self.step_grains_with(usize::MAX, steps & 1 == 1, true);
            steps += 1;
        }
        self.grains.clear();
        self.finish_tick();
        steps
    }
}
