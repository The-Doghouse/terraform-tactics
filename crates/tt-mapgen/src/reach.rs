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
//!   px within `flip_reach` (high jump), when the air above the take-off spot is clear.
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
use tt_terrain::{MaterialFlags, Terrain, CHUNK};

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
    /// How high a high jump climbs, px.
    pub flip_up: u32,
    /// How far a high jump carries, px.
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

/// Pixel class for the node scan.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Air,
    /// Solid ground; `true` if hazardous (never a node).
    Solid(bool),
    /// Liquid; `true` if hazardous (lava: its surface is a node).
    Liquid(bool),
}

/// Standable nodes per column, scanning rows `0..limit` (above the sea).
///
/// Returns `(col_start, ys, opens)`: `col_start[x]..col_start[x + 1]` indexes column `x`,
/// `ys` is each node's ground row (ascending within a column) and `opens` the number of
/// consecutive air pixels directly above it. Walks chunk tiles in storage order, skipping
/// all-air chunks, so it touches each stored byte once.
fn scan_nodes(t: &Terrain, head: i32, limit: i32) -> (Vec<u32>, Vec<i32>, Vec<i32>) {
    let w = t.width() as i32;
    let mut lut = [Class::Air; 256];
    for (m, slot) in lut.iter_mut().enumerate().skip(1) {
        let f = t.material_flags(MaterialId(m as u8));
        let hazard = f.contains(MaterialFlags::HAZARD);
        *slot = if f.contains(MaterialFlags::SOLID) {
            Class::Solid(hazard)
        } else {
            Class::Liquid(hazard)
        };
    }
    let c = CHUNK as i32;
    let mut open = vec![0i32; w as usize];
    let mut cols: Vec<Vec<(i32, i32)>> = vec![Vec::new(); w as usize];
    for cy in 0..t.chunks_y() as i32 {
        let y0 = cy * c;
        let rows = (limit - y0).min(c);
        if rows <= 0 {
            break;
        }
        for cx in 0..t.chunks_x() as i32 {
            let x0 = cx * c;
            let cols_here = (w - x0).min(c);
            let idx = (cy as u32 * t.chunks_x() + cx as u32) as usize;
            if t.chunks()[idx].is_empty() {
                for o in &mut open[x0 as usize..(x0 + cols_here) as usize] {
                    *o += rows;
                }
                continue;
            }
            let px = t.chunk_pixels(idx);
            for ly in 0..rows {
                let y = y0 + ly;
                let row = &px[(ly * c) as usize..(ly * c + cols_here) as usize];
                for (lx, &m) in row.iter().enumerate() {
                    let x = x0 as usize + lx;
                    match lut[m as usize] {
                        Class::Air => open[x] += 1,
                        Class::Solid(hazard) => {
                            if open[x] >= head && !hazard {
                                cols[x].push((y, open[x]));
                            }
                            open[x] = 0;
                        }
                        Class::Liquid(hazard) => {
                            if open[x] >= head && hazard {
                                cols[x].push((y, open[x]));
                            }
                            open[x] = 0;
                        }
                    }
                }
            }
        }
    }
    let n: usize = cols.iter().map(Vec::len).sum();
    let (mut col_start, mut ys, mut opens) = (
        Vec::with_capacity(w as usize + 1),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    for col in &cols {
        col_start.push(ys.len() as u32);
        for &(y, o) in col {
            ys.push(y);
            opens.push(o);
        }
    }
    (col_start, ys, opens)
}

/// Nodes bucketed by position (CSR), for jump-candidate queries.
struct Buckets {
    bw: i32,
    bh: i32,
    nx: i32,
    ny: i32,
    start: Vec<u32>,
    /// `(node, x, y)`, grouped by bucket.
    items: Vec<(u32, i32, i32)>,
}

impl Buckets {
    const W: i32 = 64;
    const H: i32 = 32;

    fn new(col_start: &[u32], ys: &[i32], w: i32, h: i32) -> Buckets {
        let (bw, bh) = (Self::W, Self::H);
        let (nx, ny) = ((w + bw - 1) / bw, (h + bh - 1) / bh);
        let cell = |x: i32, y: i32| ((y / bh) * nx + x / bw) as usize;
        let mut count = vec![0u32; (nx * ny) as usize + 1];
        for x in 0..w {
            for j in col_start[x as usize]..col_start[x as usize + 1] {
                count[cell(x, ys[j as usize]) + 1] += 1;
            }
        }
        for k in 1..count.len() {
            count[k] += count[k - 1];
        }
        let start = count.clone();
        let mut fill = count;
        let mut items = vec![(0u32, 0i32, 0i32); ys.len()];
        for x in 0..w {
            for j in col_start[x as usize]..col_start[x as usize + 1] {
                let y = ys[j as usize];
                let c = cell(x, y);
                items[fill[c] as usize] = (j, x, y);
                fill[c] += 1;
            }
        }
        Buckets {
            bw,
            bh,
            nx,
            ny,
            start,
            items,
        }
    }

    /// Call `f(node, x, y)` for every node with `x0 <= x <= x1` and `y0 <= y < y1` (and
    /// possibly a few just outside; callers filter exactly).
    fn for_each_in(&self, x0: i32, x1: i32, y0: i32, y1: i32, mut f: impl FnMut(u32, i32, i32)) {
        if y1 <= y0 {
            return;
        }
        let bx0 = (x0.max(0) / self.bw).min(self.nx - 1);
        let bx1 = (x1.max(0) / self.bw).min(self.nx - 1);
        let by0 = (y0.max(0) / self.bh).min(self.ny - 1);
        let by1 = ((y1 - 1).max(0) / self.bh).min(self.ny - 1);
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                let c = (by * self.nx + bx) as usize;
                for &(j, x, y) in &self.items[self.start[c] as usize..self.start[c + 1] as usize] {
                    if x >= x0 && x <= x1 && y >= y0 && y < y1 {
                        f(j, x, y);
                    }
                }
            }
        }
    }
}

impl ReachField {
    /// Build the field. Pure and deterministic.
    ///
    /// Cost is one pass over the grid's chunks (all-air chunks are skipped) plus the jump
    /// search over nodes; see `benches`/the crate-drop notes in `tt-sim`.
    pub fn new(t: &Terrain, rules: &ReachRules) -> ReachField {
        let (w, h) = (t.width() as i32, t.height() as i32);
        let water_y = t.water_level.floor_int().clamp(0, h as i64) as i32;
        let head = rules.headroom as i32;
        let (mut col_start, ys, opens) = scan_nodes(t, head, h.min(water_y + 1));
        col_start.push(ys.len() as u32);
        let n = ys.len();
        let mut parent: Vec<u32> = (0..n as u32).collect();
        let col = |x: i32| -> core::ops::Range<usize> {
            col_start[x as usize] as usize..col_start[x as usize + 1] as usize
        };
        // Is the column above node `i` (ground `g`) open for another `up` px over its
        // headroom? The scan recorded the run of air above every node, and the map top
        // counts as open.
        let clear_above = |i: usize, g: i32, up: i32| opens[i] >= g.min(up + head);
        let step = rules.max_step as i32;
        for x in 0..w - 1 {
            for i in col(x) {
                let g = ys[i];
                // Walk to the right (left is the same edge from the other side).
                for j in col(x + 1) {
                    if (ys[j] - g).abs() <= step {
                        union(&mut parent, i as u32, j as u32);
                    }
                }
                // Drop: no step-able ground, so fall to the first node below, either side.
                for nx in [x + 1, x - 1] {
                    if nx >= 0 && !col(nx).any(|j| (ys[j] - g).abs() <= step) {
                        if let Some(j) = col(nx).find(|&j| ys[j] > g + step) {
                            union(&mut parent, i as u32, j as u32);
                        }
                    }
                }
            }
        }
        // Jumps: from each node up to a higher node within the envelope. A node `i` at
        // `(x, g)` joins every node `j` at `(tx, yj)`, `tx != x`, with
        // `g - max_up(dx) <= yj < g - step`, where `max_up` is `flip_up` within `flip_reach`
        // for a node with high-jump headroom, else `jump_up` within `jump_reach`. Candidates
        // come from a bucket grid, so the cost scales with nodes near each jump, not with
        // the columns it spans.
        let (ju, jr) = (rules.jump_up as i32, rules.jump_reach as i32);
        let (fu, fr) = (rules.flip_up as i32, rules.flip_reach as i32);
        let reach = jr.max(fr);
        let grid = Buckets::new(&col_start, &ys, w, h);
        for x in 0..w {
            for i in col(x) {
                let g = ys[i];
                let tall = clear_above(i, g, fu);
                if !tall && !clear_above(i, g, ju) {
                    continue;
                }
                let max_up = |dx: i32| {
                    if tall && dx <= fr {
                        fu
                    } else if dx <= jr {
                        ju
                    } else {
                        0
                    }
                };
                let up = if tall { fu.max(ju) } else { ju };
                if up <= step {
                    continue;
                }
                grid.for_each_in(x - reach, x + reach, g - up, g - step, |j, tx, yj| {
                    let dx = (tx - x).abs();
                    let mu = max_up(dx);
                    if tx != x && dx <= reach && mu > step && yj >= g - mu && yj < g - step {
                        union(&mut parent, i as u32, j);
                    }
                });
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
}

/// The original column-by-column implementation, kept as the oracle for [`ReachField::new`].
#[cfg(test)]
mod reference {
    use super::*;

    impl ReachField {
        pub(super) fn build(t: &Terrain, rules: &ReachRules) -> ReachField {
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
    }

    #[test]
    fn fast_field_matches_reference() {
        use crate::{generate_map, Registry, Requirements};
        use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
        use tt_terrain::MaterialTable;
        let reg = Registry::standard();
        let sizes = [
            MapSize::Small,
            MapSize::Custom {
                width: 1000,
                height: 333,
            }, // partial chunks on both axes
            MapSize::Medium,
        ];
        let rules = [
            ReachRules::default(),
            ReachRules {
                headroom: 3,
                max_step: 0,
                jump_up: 90,
                jump_reach: 5,
                flip_up: 1,
                flip_reach: 100,
            },
        ];
        let mut checked = 0;
        for size in sizes {
            for g in reg.iter() {
                for seed in 0..4 {
                    for water in [Fx::ZERO, Fx::from_ratio(1, 10), Fx::from_ratio(45, 100)] {
                        let p = MapParams {
                            map_type: MapTypeId(g.id().into()),
                            theme: ThemeId("grassland".into()),
                            size,
                            seed,
                            water_level: water,
                            cavern: seed % 2 == 1,
                            object_density: Fx::ZERO,
                            bridges: 0,
                            custom: Default::default(),
                        };
                        let Ok(m) = generate_map(
                            &reg,
                            &p,
                            &MaterialTable::standard(),
                            &Requirements::default(),
                        ) else {
                            continue;
                        };
                        for r in &rules {
                            assert_eq!(
                                ReachField::new(&m.terrain, r),
                                ReachField::build(&m.terrain, r),
                                "{} {size:?} seed {seed}",
                                g.id()
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 300, "{checked}");
    }
}

/// Open air (#743): the air a flying mole (rope, jetpack, parachute, helicopter) can reach
/// from the sky, on a grid of [`OpenAir::CELL`] px cells. A cell is passable when none of
/// its corners or its centre is solid or liquid; the flood starts from the top row and
/// both sides above the sea. On an enclosed map (a cavern, #745) the main body of air is
/// open too: the largest connected air, when it's bigger than what the sky reaches. A
/// spawn point whose air is open can be reached with movement tools even when no walk
/// joins it to the rest; one in a sealed pocket can't.
#[derive(Clone, Debug)]
pub struct OpenAir {
    w: i32,
    h: i32,
    open: Vec<bool>,
}

impl OpenAir {
    /// Cell size, px: under a mole's width, so a passage it fits through has open cells.
    pub const CELL: i32 = 4;

    /// Flood the open air of `t`.
    pub fn new(t: &Terrain) -> OpenAir {
        let c = Self::CELL;
        let (tw, th) = (t.width() as i32, t.height() as i32);
        let (w, h) = (tw / c, th / c);
        let blocked = |x: i32, y: i32| {
            let x = x.clamp(0, tw - 1);
            let y = y.clamp(0, th - 1);
            t.is_solid(x, y)
                || t.material_flags(t.material_at(x, y))
                    .contains(MaterialFlags::LIQUID)
        };
        let pass: Vec<bool> = (0..h)
            .flat_map(|cy| (0..w).map(move |cx| (cx, cy)))
            .map(|(cx, cy)| {
                let (x0, y0) = (cx * c, cy * c);
                ![
                    (0, 0),
                    (c - 1, 0),
                    (0, c - 1),
                    (c - 1, c - 1),
                    (c / 2, c / 2),
                ]
                .iter()
                .any(|&(dx, dy)| blocked(x0 + dx, y0 + dy))
            })
            .collect();
        let mut open = vec![false; (w * h) as usize];
        let mut stack: Vec<(i32, i32)> = Vec::new();
        let sea = (t.water_level.floor_int() as i32 / c).clamp(0, h);
        let seed = |cx: i32, cy: i32, open: &mut Vec<bool>, stack: &mut Vec<(i32, i32)>| {
            let i = (cy * w + cx) as usize;
            if pass[i] && !open[i] {
                open[i] = true;
                stack.push((cx, cy));
            }
        };
        for cx in 0..w {
            seed(cx, 0, &mut open, &mut stack);
        }
        for cy in 0..sea {
            seed(0, cy, &mut open, &mut stack);
            seed(w - 1, cy, &mut open, &mut stack);
        }
        let flood = |open: &mut Vec<bool>, stack: &mut Vec<(i32, i32)>| {
            let mut n = 0usize;
            while let Some((cx, cy)) = stack.pop() {
                n += 1;
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx >= 0 && ny >= 0 && nx < w && ny < h {
                        seed(nx, ny, open, stack);
                    }
                }
            }
            n
        };
        let sky = flood(&mut open, &mut stack);
        // Label the air the sky doesn't reach and find its largest body (ties to the first
        // in scan order).
        let mut label = vec![0u32; (w * h) as usize];
        let (mut best, mut best_n, mut next) = (0u32, 0usize, 0u32);
        for start in 0..(w * h) as usize {
            if !pass[start] || open[start] || label[start] != 0 {
                continue;
            }
            next += 1;
            label[start] = next;
            stack.push((start as i32 % w, start as i32 / w));
            let mut n = 0usize;
            while let Some((cx, cy)) = stack.pop() {
                n += 1;
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx >= 0 && ny >= 0 && nx < w && ny < h {
                        let j = (ny * w + nx) as usize;
                        if pass[j] && !open[j] && label[j] == 0 {
                            label[j] = next;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            if n > best_n {
                (best, best_n) = (next, n);
            }
        }
        if best_n > sky {
            for (o, &l) in open.iter_mut().zip(&label) {
                *o |= l == best;
            }
        }
        OpenAir { w, h, open }
    }

    /// Whether the air at a mole's head over feet `p` (a few px up) is open to the sky.
    pub fn reaches(&self, p: IVec2) -> bool {
        let c = Self::CELL;
        (2..=4).any(|k| {
            let (cx, cy) = (p.x / c, (p.y - k * c) / c);
            cx >= 0
                && cy >= 0
                && cx < self.w
                && cy < self.h
                && self.open[(cy * self.w + cx) as usize]
        })
    }
}
