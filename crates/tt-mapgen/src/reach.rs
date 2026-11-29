//! Worm-movement reachability (§6.3): which surfaces a worm can get between by walking,
//! dropping and jumping, without movement tools.
//!
//! **Nodes** are ground pixels a worm can stand on: solid, with `headroom` px of open air
//! (not liquid) above, and above the sea. The surface of a **hazardous liquid** (lava) is
//! a node too: it burns but does not kill outright, so a worm can wade across it. Water
//! drowns, so it is never a node. Spawns are still kept off hazards
//! ([`crate::solve_spawn_points`]). **Edges** join two nodes when a worm can move
//! from one to the other:
//! - **Walk:** neighbouring columns whose ground differs by at most `max_step`.
//! - **Drop:** walking off a ledge onto the first ground below in the next column.
//! - **Jump:** up to `jump_up` px higher within `jump_reach` columns, or up to `flip_up`
//!   px within `flip_reach` (backflip), when the air above the take-off spot is clear.
//!
//! Edges are treated as two-way: a drop that cannot be climbed back still **connects**
//! two areas (a worm on either side can reach the other with a weapon or tool). The result
//! is a union-find over nodes. [`ReachField::component_at`] answers "which area is this
//! point in", which the pipeline uses to keep spawns together, and crates can use it to
//! land somewhere worms can get to.

use alloc::vec;
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId};
use tt_terrain::{MaterialFlags, Terrain};

/// Movement envelope. Defaults match the sim's default worm (§4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReachRules {
    /// Open air required above a node, px (the worm's height plus margin).
    pub headroom: u32,
    /// Largest step a walking worm takes up or down, px (`scheme.max_step_px`).
    pub max_step: u32,
    /// How high a forward jump climbs, px.
    pub jump_up: u32,
    /// How far a forward jump carries, px.
    pub jump_reach: u32,
    /// How high a backflip climbs, px.
    pub flip_up: u32,
    /// How far a backflip carries, px.
    pub flip_reach: u32,
}

impl Default for ReachRules {
    fn default() -> Self {
        ReachRules {
            headroom: 14,
            max_step: 7,
            jump_up: 26,
            jump_reach: 64,
            flip_up: 60,
            flip_reach: 18,
        }
    }
}

/// The reachability field of one terrain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReachField {
    /// `col_start[x]..col_start[x + 1]` indexes the nodes of column `x`.
    col_start: Vec<u32>,
    /// Node ground `y`, ascending within each column.
    ys: Vec<i32>,
    /// Component id per node (the union-find root, canonicalised to the lowest index).
    comp: Vec<u32>,
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let p = parent[i as usize];
        parent[i as usize] = parent[p as usize];
        i = p;
    }
    i
}

fn union(parent: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    // The lower index becomes the root, so roots do not depend on edge order.
    if ra < rb {
        parent[rb as usize] = ra;
    } else if rb < ra {
        parent[ra as usize] = rb;
    }
}

impl ReachField {
    /// Build the field. Pure and deterministic.
    pub fn new(t: &Terrain, rules: &ReachRules) -> ReachField {
        let (w, h) = (t.width() as i32, t.height() as i32);
        let water_y = t.water_level.floor_int().clamp(0, h as i64) as i32;
        let head = rules.headroom as i32;
        let air = |x: i32, y: i32| t.material_at(x, y) == MaterialId::AIR;
        let mut col_start = Vec::with_capacity(w as usize + 1);
        let mut ys = Vec::new();
        for x in 0..w {
            col_start.push(ys.len() as u32);
            // Scan down; `open` counts consecutive air pixels above `y`.
            let mut open = 0;
            for y in 0..h.min(water_y + 1) {
                if t.is_solid(x, y) {
                    let hazard = t
                        .material_flags(t.material_at(x, y))
                        .contains(MaterialFlags::HAZARD);
                    if open >= head && !hazard {
                        ys.push(y);
                    }
                    open = 0;
                } else if air(x, y) {
                    open += 1;
                } else {
                    // Liquid: lava's surface can be waded across; water cannot.
                    let hazard = t
                        .material_flags(t.material_at(x, y))
                        .contains(MaterialFlags::HAZARD);
                    if open >= head && hazard {
                        ys.push(y);
                    }
                    open = 0;
                }
            }
        }
        col_start.push(ys.len() as u32);
        let n = ys.len();
        let mut parent: Vec<u32> = (0..n as u32).collect();
        let col = |x: i32| -> core::ops::Range<usize> {
            col_start[x as usize] as usize..col_start[x as usize + 1] as usize
        };
        // Is the column above node (x, g) open for another `up` px over its headroom?
        let clear_above =
            |x: i32, g: i32, up: i32| ((g - up - head).max(0)..g - head).all(|y| air(x, y));
        let step = rules.max_step as i32;
        for x in 0..w - 1 {
            for i in col(x) {
                let g = ys[i];
                // Walk to the right (left is the same edge from the other side).
                let mut walked = false;
                for j in col(x + 1) {
                    if (ys[j] - g).abs() <= step {
                        union(&mut parent, i as u32, j as u32);
                        walked = true;
                    }
                }
                // Drop: no step-able ground, so fall to the first node below, either side.
                if !walked {
                    if let Some(j) = col(x + 1).find(|&j| ys[j] > g + step) {
                        union(&mut parent, i as u32, j as u32);
                    }
                }
                if x > 0 && !col(x - 1).any(|j| (ys[j] - g).abs() <= step) {
                    if let Some(j) = col(x - 1).find(|&j| ys[j] > g + step) {
                        union(&mut parent, i as u32, j as u32);
                    }
                }
            }
        }
        // Jumps: from each node up to a higher node within the envelope.
        let (ju, jr) = (rules.jump_up as i32, rules.jump_reach as i32);
        let (fu, fr) = (rules.flip_up as i32, rules.flip_reach as i32);
        for x in 0..w {
            for i in col(x) {
                let g = ys[i];
                let tall = clear_above(x, g, fu);
                if !tall && !clear_above(x, g, ju) {
                    continue;
                }
                let reach = jr.max(fr);
                for tx in (x - reach).max(0)..=(x + reach).min(w - 1) {
                    if tx == x {
                        continue;
                    }
                    let dx = (tx - x).abs();
                    let max_up = if tall && dx <= fr {
                        fu
                    } else if dx <= jr {
                        ju
                    } else {
                        0
                    };
                    if max_up <= step {
                        continue;
                    }
                    // Targets higher than a step and at most `max_up` up (ys ascend).
                    let c = col(tx);
                    let lo = c.start + ys[c.clone()].partition_point(|&y| y < g - max_up);
                    let hi = c.start + ys[c.clone()].partition_point(|&y| y < g - step);
                    for j in lo..hi {
                        union(&mut parent, i as u32, j as u32);
                    }
                }
            }
        }
        let comp = (0..n as u32).map(|i| find(&mut parent, i)).collect();
        ReachField {
            col_start,
            ys,
            comp,
        }
    }

    /// Number of nodes (standable ground pixels).
    pub fn node_count(&self) -> usize {
        self.ys.len()
    }

    /// Component of the ground under a worm whose feet are at `p` (ground at `p.y + 1`),
    /// allowing a couple of pixels of slack.
    pub fn component_at(&self, p: IVec2) -> Option<u32> {
        if p.x < 0 || p.x as usize + 1 >= self.col_start.len() {
            return None;
        }
        let r = self.col_start[p.x as usize] as usize..self.col_start[p.x as usize + 1] as usize;
        r.clone()
            .filter(|&j| (self.ys[j] - (p.y + 1)).abs() <= 2)
            .min_by_key(|&j| (self.ys[j] - (p.y + 1)).abs())
            .map(|j| self.comp[j])
    }

    /// The component holding the most of `points`, and that share of them (`0` when empty).
    /// Ties go to the lower component id.
    pub fn main_component(&self, points: &[IVec2]) -> Option<(u32, Fx)> {
        let mut ids: Vec<u32> = points
            .iter()
            .filter_map(|&p| self.component_at(p))
            .collect();
        if ids.is_empty() {
            return None;
        }
        ids.sort_unstable();
        let (mut best, mut best_n, mut run) = (ids[0], 0usize, 0usize);
        for (k, &id) in ids.iter().enumerate() {
            run = if k > 0 && ids[k - 1] == id {
                run + 1
            } else {
                1
            };
            if run > best_n {
                best = id;
                best_n = run;
            }
        }
        Some((best, Fx::from_ratio(best_n as i64, points.len() as i64)))
    }

    /// Component sizes in nodes, by component id (only roots are non-zero).
    pub fn component_sizes(&self) -> Vec<u32> {
        let mut s = vec![0u32; self.comp.len()];
        for &c in &self.comp {
            s[c as usize] += 1;
        }
        s
    }
}
