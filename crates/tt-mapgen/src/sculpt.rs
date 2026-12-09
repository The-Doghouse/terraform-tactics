//! A toolkit for sculpting maps (#469): a material canvas and the shapes and features
//! generators compose on it, from discs and ellipses to tunnels, arches, floating islands,
//! hoodoos and ruins.
//!
//! Everything is integer or [`Fx`] arithmetic and draws only from the caller's RNG, so a
//! generator built on it stays a pure function of its inputs (§3). Shapes are tested with
//! exact integer inequalities (`dx² + dy² ≤ r²` in `i64`), never with square roots.

use crate::noise::{fbm_1d, Octaves};
use alloc::vec;
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::MaterialId;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// What a stamp does to each pixel it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Make it air, except bedrock (indestructible anchors survive carving).
    Carve,
    /// Overwrite it with a material.
    Fill(MaterialId),
    /// Put a material only where there is air (or liquid).
    Add(MaterialId),
    /// Put a material only where there is already something solid.
    Paint(MaterialId),
}

/// A material grid to sculpt in, the size of the map.
#[derive(Clone, Debug)]
pub struct Canvas {
    /// Width in pixels.
    pub w: i32,
    /// Height in pixels.
    pub h: i32,
    cells: Vec<MaterialId>,
}

impl Canvas {
    /// An all-air canvas.
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas {
            w,
            h,
            cells: vec![m::AIR; (w.max(0) * h.max(0)) as usize],
        }
    }

    /// The material at `(x, y)`; air outside.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> MaterialId {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            m::AIR
        } else {
            self.cells[(y * self.w + x) as usize]
        }
    }

    /// Whether `(x, y)` holds ground (not air, water or lava).
    #[inline]
    pub fn solid(&self, x: i32, y: i32) -> bool {
        let c = self.get(x, y);
        c != m::AIR && c != m::WATER && c != m::LAVA
    }

    /// Set `(x, y)`; ignored outside.
    #[inline]
    pub fn set(&mut self, x: i32, y: i32, mat: MaterialId) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.cells[(y * self.w + x) as usize] = mat;
        }
    }

    /// Apply `op` at `(x, y)`.
    #[inline]
    pub fn apply(&mut self, x: i32, y: i32, op: Op) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let i = (y * self.w + x) as usize;
        let c = self.cells[i];
        let liquid = c == m::WATER || c == m::LAVA;
        self.cells[i] = match op {
            Op::Carve if c == m::BEDROCK => c,
            Op::Carve => m::AIR,
            Op::Fill(n) => n,
            Op::Add(n) if c == m::AIR || liquid => n,
            Op::Paint(n) if c != m::AIR && !liquid && c != m::BEDROCK => n,
            _ => c,
        };
    }

    /// Round every edge of the ground (#648): the solid mask is filtered with a triangle
    /// kernel `2r + 1` px wide (two box passes, in integers) and re-thresholded at half, so
    /// stair steps, stamped discs and one-pixel noise become smooth curves while shapes
    /// wider than the kernel keep their size. A pixel that turns solid takes the material
    /// of the nearest solid pixel above or beside it; one that turns to air is carved.
    /// Liquids, bedrock and built materials (girder, concrete) are never changed, and the
    /// map's edges extend outward, so the borders don't erode.
    pub fn smooth(&mut self, r: i32) {
        let r = r.max(1);
        let (w, h) = (self.w as usize, self.h as usize);
        if w == 0 || h == 0 {
            return;
        }
        let fixed = |c: MaterialId| {
            c == m::WATER || c == m::LAVA || c == m::BEDROCK || c == m::GIRDER || c == m::CONCRETE
        };
        // A box sum of radius `r` along rows, then along columns, with clamped edges.
        let box_rows = |src: &[u16], dst: &mut [u16]| {
            let r = r as usize;
            for (row, out) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)) {
                let at = |x: isize| row[x.clamp(0, w as isize - 1) as usize] as u32;
                let mut acc: u32 = (-(r as isize)..=r as isize).map(at).sum();
                for (x, o) in out.iter_mut().enumerate() {
                    *o = acc as u16;
                    // Interior columns index directly; only the ends clamp.
                    let (add, sub) = (x + r + 1, x as isize - r as isize);
                    let p = if add < w {
                        row[add] as u32
                    } else {
                        row[w - 1] as u32
                    };
                    let q = if sub >= 0 {
                        row[sub as usize] as u32
                    } else {
                        row[0] as u32
                    };
                    acc = acc + p - q;
                }
            }
        };
        // Down the columns, a row at a time (a running sum per column), so memory is
        // read in order.
        let box_cols = |src: &[u16], dst: &mut [u16]| {
            let row = |y: i64| {
                let y = y.clamp(0, h as i64 - 1) as usize;
                &src[y * w..(y + 1) * w]
            };
            let mut acc = vec![0u32; w];
            for d in -(r as i64)..=r as i64 {
                for (a, &v) in acc.iter_mut().zip(row(d)) {
                    *a += v as u32;
                }
            }
            for y in 0..h {
                for (o, &a) in dst[y * w..(y + 1) * w].iter_mut().zip(&acc) {
                    *o = a as u16;
                }
                let (add, sub) = (row(y as i64 + r as i64 + 1), row(y as i64 - r as i64));
                for ((a, &p), &q) in acc.iter_mut().zip(add).zip(sub) {
                    *a = *a + p as u32 - q as u32;
                }
            }
        };
        let mask: Vec<u16> = self
            .cells
            .iter()
            .map(|&c| u16::from(c != m::AIR && c != m::WATER && c != m::LAVA))
            .collect();
        let mut a = vec![0u16; w * h];
        let mut b = vec![0u16; w * h];
        box_rows(&mask, &mut a);
        box_cols(&a, &mut b); // ≤ (2r+1)² = 49 for r = 3
        box_rows(&b, &mut a);
        box_cols(&a, &mut b); // ≤ (2r+1)⁴: fits u16 for r ≤ 3
        let k = (2 * r as u32 + 1).pow(4);
        let old = self.cells.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let c = old[i];
                if fixed(c) {
                    continue;
                }
                let solid = 2 * b[i] as u32 > k;
                if solid && c == m::AIR {
                    // The nearest ground above, beside or below, by ring.
                    let pick = (1..=r + 2).find_map(|d| {
                        [(0, -d), (-d, 0), (d, 0), (0, d), (-d, -d), (d, -d)]
                            .into_iter()
                            .map(|(dx, dy)| self.get(x as i32 + dx, y as i32 + dy))
                            .find(|&n| n != m::AIR && n != m::WATER && n != m::LAVA)
                    });
                    self.cells[i] = pick.unwrap_or(m::ROCK);
                } else if !solid && c != m::AIR {
                    self.cells[i] = m::AIR;
                }
            }
        }
    }

    /// Fill sealed air pockets smaller than `min_area` px (#648): a cave nobody can reach
    /// or see into reads as a hole in cheese. Air connected (4-way) to the map's top or
    /// sides, or to any liquid, stays open. A filled pixel takes the material of the first
    /// ground above it.
    pub fn fill_pockets(&mut self, min_area: usize) {
        let (w, h) = (self.w as usize, self.h as usize);
        let mut seen = vec![false; w * h];
        let mut stack: Vec<usize> = Vec::new();
        let mut comp: Vec<usize> = Vec::new();
        for start in 0..w * h {
            if seen[start] || self.cells[start] != m::AIR {
                continue;
            }
            seen[start] = true;
            stack.push(start);
            comp.clear();
            let mut open = false;
            while let Some(i) = stack.pop() {
                // Only a component that may still be filled needs its pixels listed.
                if !open && comp.len() < min_area {
                    comp.push(i);
                }
                let (x, y) = (i % w, i / w);
                if y == 0 || x == 0 || x + 1 == w {
                    open = true;
                }
                let mut visit = |j: usize, seen: &mut Vec<bool>, stack: &mut Vec<usize>| {
                    let c = self.cells[j];
                    if c == m::WATER || c == m::LAVA {
                        open = true;
                    } else if c == m::AIR && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                };
                if x > 0 {
                    visit(i - 1, &mut seen, &mut stack);
                }
                if x + 1 < w {
                    visit(i + 1, &mut seen, &mut stack);
                }
                if y > 0 {
                    visit(i - w, &mut seen, &mut stack);
                }
                if y + 1 < h {
                    visit(i + w, &mut seen, &mut stack);
                }
            }
            if !open && comp.len() < min_area {
                comp.sort_unstable();
                for &i in &comp {
                    // Row-major order: the pixel above is already ground (or filled).
                    let above = if i >= w { self.cells[i - w] } else { m::ROCK };
                    self.cells[i] = if above == m::AIR { m::ROCK } else { above };
                }
            }
        }
    }

    /// Remove ground floating free in pieces smaller than `min_area` px (#648): crumbs left
    /// where carves cut thin things loose. Ground touching the bottom row, holding bedrock
    /// (an anchored island) or as large as `min_area` stays. 4-connected.
    pub fn drop_crumbs(&mut self, min_area: usize) {
        let (w, h) = (self.w as usize, self.h as usize);
        let ground = |c: MaterialId| c != m::AIR && c != m::WATER && c != m::LAVA;
        let mut seen = vec![false; w * h];
        let mut stack: Vec<usize> = Vec::new();
        let mut comp: Vec<usize> = Vec::new();
        for start in 0..w * h {
            if seen[start] || !ground(self.cells[start]) {
                continue;
            }
            seen[start] = true;
            stack.push(start);
            comp.clear();
            let mut keep = false;
            while let Some(i) = stack.pop() {
                if !keep && comp.len() < min_area {
                    comp.push(i);
                }
                let (x, y) = (i % w, i / w);
                if y + 1 == h || self.cells[i] == m::BEDROCK {
                    keep = true;
                }
                let mut near = [usize::MAX; 4];
                if x > 0 {
                    near[0] = i - 1;
                }
                if x + 1 < w {
                    near[1] = i + 1;
                }
                if y > 0 {
                    near[2] = i - w;
                }
                if y + 1 < h {
                    near[3] = i + w;
                }
                for j in near {
                    if j != usize::MAX && !seen[j] && ground(self.cells[j]) {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
            if !keep && comp.len() < min_area {
                // (The list stops growing at `min_area`, so a full list means kept.)
                for &i in &comp {
                    self.cells[i] = m::AIR;
                }
            }
        }
    }

    /// The first solid row of column `x` from the top, or `h` if the column is empty.
    pub fn top(&self, x: i32) -> i32 {
        (0..self.h).find(|&y| self.solid(x, y)).unwrap_or(self.h)
    }

    /// Fill rows `y0..y1` of column `x` with `op`.
    pub fn column(&mut self, x: i32, y0: i32, y1: i32, op: Op) {
        for y in y0.max(0)..y1.min(self.h) {
            self.apply(x, y, op);
        }
    }

    /// A disc of radius `r` centred on `(cx, cy)`.
    pub fn disc(&mut self, cx: i32, cy: i32, r: i32, op: Op) {
        self.ellipse(cx, cy, r, r, op);
    }

    /// An axis-aligned ellipse with radii `rx`, `ry`.
    pub fn ellipse(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, op: Op) {
        let (rx, ry) = (rx.max(1) as i64, ry.max(1) as i64);
        let lim = rx * rx * ry * ry;
        for y in (cy - ry as i32).max(0)..=(cy + ry as i32).min(self.h - 1) {
            let dy = (y - cy) as i64;
            for x in (cx - rx as i32).max(0)..=(cx + rx as i32).min(self.w - 1) {
                let dx = (x - cx) as i64;
                if dx * dx * ry * ry + dy * dy * rx * rx <= lim {
                    self.apply(x, y, op);
                }
            }
        }
    }

    /// A stroke of radius `r` from `(x0, y0)` to `(x1, y1)` (a capsule).
    pub fn capsule(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), r: i32, op: Op) {
        let (ax, ay, bx, by) = (x0 as i64, y0 as i64, x1 as i64, y1 as i64);
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1);
        let r = r.max(1) as i64;
        let (lx, hx) = (x0.min(x1) - r as i32, x0.max(x1) + r as i32);
        let (ly, hy) = (y0.min(y1) - r as i32, y0.max(y1) + r as i32);
        for y in ly.max(0)..=hy.min(self.h - 1) {
            for x in lx.max(0)..=hx.min(self.w - 1) {
                let (px, py) = (x as i64 - ax, y as i64 - ay);
                // Closest point on the segment, as t = num / len2 in [0, 1].
                let num = (px * dx + py * dy).clamp(0, len2);
                // |p - t·d|² · len2² ≤ r² · len2², all in i128 to stay exact.
                let ex = px as i128 * len2 as i128 - num as i128 * dx as i128;
                let ey = py as i128 * len2 as i128 - num as i128 * dy as i128;
                let l2 = len2 as i128;
                if ex * ex + ey * ey <= (r as i128 * r as i128) * l2 * l2 {
                    self.apply(x, y, op);
                }
            }
        }
    }

    /// The upper half of an elliptical ring: a natural arch or bridge whose deck tops out at
    /// `cy - ry`, standing on feet at `(cx ± rx, cy)`, `thick` px deep.
    pub fn arch(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, thick: i32, op: Op) {
        let (ox, oy) = (rx.max(2) as i64, ry.max(2) as i64);
        let (ix, iy) = ((rx - thick).max(1) as i64, (ry - thick).max(1) as i64);
        for y in (cy - ry).max(0)..=cy.min(self.h - 1) {
            let dy = (y - cy) as i64;
            for x in (cx - rx).max(0)..=(cx + rx).min(self.w - 1) {
                let dx = (x - cx) as i64;
                let outer = dx * dx * oy * oy + dy * dy * ox * ox <= ox * ox * oy * oy;
                let inner = dx * dx * iy * iy + dy * dy * ix * ix < ix * ix * iy * iy;
                if outer && !inner {
                    self.apply(x, y, op);
                }
            }
        }
    }

    /// A triangle pointing down from a base on row `y`, `half` px each side of `x`, `len`
    /// long: icicles and the dripping undersides of floating islands.
    pub fn spike_down(&mut self, x: i32, y: i32, half: i32, len: i32, op: Op) {
        for d in 0..len.max(1) {
            let hw = half * (len - d) / len.max(1);
            for dx in -hw..=hw {
                self.apply(x + dx, y + d, op);
            }
        }
    }

    /// A triangle pointing up from a base on row `y` (a stalagmite).
    pub fn spike_up(&mut self, x: i32, y: i32, half: i32, len: i32, op: Op) {
        for d in 0..len.max(1) {
            let hw = half * (len - d) / len.max(1);
            for dx in -hw..=hw {
                self.apply(x + dx, y - d, op);
            }
        }
    }

    /// Bake into a [`Terrain`] (water level and borders left at their defaults).
    pub fn to_terrain(&self, materials: &MaterialTable) -> Terrain {
        let mut t = Terrain::new(self.w as u32, self.h as u32, materials);
        let w = self.w;
        let cells = &self.cells;
        t.fill_with(|x, y| cells[(y * w + x) as usize]);
        t
    }

    /// Fraction of non-air pixels, in percent.
    pub fn solid_percent(&self) -> i64 {
        let n = self.cells.iter().filter(|&&c| c != m::AIR).count() as i64;
        n * 100 / (self.cells.len() as i64).max(1)
    }
}

/// Unit direction for `turn` sixteenths of a full turn, scaled by 1024 (0 = right, 4 =
/// down, 8 = left, 12 = up): integer steering for tunnels without trig.
pub fn dir16(turn: i32) -> (i32, i32) {
    const T: [(i32, i32); 16] = [
        (1024, 0),
        (946, 392),
        (724, 724),
        (392, 946),
        (0, 1024),
        (-392, 946),
        (-724, 724),
        (-946, 392),
        (-1024, 0),
        (-946, -392),
        (-724, -724),
        (-392, -946),
        (0, -1024),
        (392, -946),
        (724, -724),
        (946, -392),
    ];
    T[turn.rem_euclid(16) as usize]
}

/// A winding tunnel (a worm's burrow), carved from `start` for `steps` steps of `step` px,
/// its radius wandering in `r_lo..=r_hi`. It keeps mostly level (turning back toward
/// horizontal), stays inside `bounds = (x0, y0, x1, y1)`, and now and then opens into a
/// chamber. Returns where it ended.
#[allow(clippy::too_many_arguments)]
pub fn tunnel(
    c: &mut Canvas,
    rng: &mut Pcg64,
    start: (i32, i32),
    steps: i32,
    step: i32,
    (r_lo, r_hi): (i32, i32),
    bounds: (i32, i32, i32, i32),
    chamber_every: i32,
) -> (i32, i32) {
    let (mut x, mut y) = start;
    let mut turn: i32 = if rng.chance(Fx::HALF) { 0 } else { 8 };
    let mut r = (r_lo + r_hi) / 2;
    for i in 0..steps {
        // Drift the heading by at most one sixteenth, pulled back toward level.
        let level = match turn.rem_euclid(16) {
            1..=3 | 9..=11 => -1,
            5..=7 | 13..=15 => 1,
            _ => 0,
        };
        turn += rng.int_in(-1, 1) as i32
            + if rng.chance(Fx::from_ratio(1, 3)) {
                level
            } else {
                0
            };
        // Never point steeply up or down for long.
        let t = turn.rem_euclid(16);
        if t == 4 || t == 12 {
            turn += if rng.chance(Fx::HALF) { 1 } else { -1 };
        }
        r = (r + rng.int_in(-1, 1) as i32).clamp(r_lo, r_hi);
        let (dx, dy) = dir16(turn);
        let (nx, ny) = (x + dx * step / 1024, y + dy * step / 1024);
        let (bx0, by0, bx1, by1) = bounds;
        if nx < bx0 + r || nx > bx1 - r || ny < by0 + r || ny > by1 - r {
            turn += 8; // turn around at the edge
            continue;
        }
        c.capsule((x, y), (nx, ny), r, Op::Carve);
        (x, y) = (nx, ny);
        if chamber_every > 0 && i > 0 && i % chamber_every == 0 && rng.chance(Fx::from_ratio(2, 3))
        {
            // A chamber: wider than high, its floor flattened by a second, lower ellipse.
            let rx = rng.int_in(r_hi as i64 * 2, r_hi as i64 * 4) as i32;
            let ry = rng.int_in(r_hi as i64 + 4, r_hi as i64 * 2) as i32;
            c.ellipse(x, y, rx, ry, Op::Carve);
            c.ellipse(x, y + ry / 2, rx * 4 / 5, ry / 2, Op::Carve);
        }
    }
    (x, y)
}

/// A floating island over `(cx, top)`: a lumpy flat top, a body `thick` deep that tapers
/// into dripping spikes beneath, and a small bedrock core so blasts can't drop it (§5.2).
/// `skin` is the surface material (soil, snow…) over a rock body.
#[allow(clippy::too_many_arguments)]
pub fn floating_island(
    c: &mut Canvas,
    rng: &mut Pcg64,
    cx: i32,
    top: i32,
    half: i32,
    thick: i32,
    skin: MaterialId,
    body: MaterialId,
) {
    let seed = rng.next_u64();
    let oct = Octaves {
        count: 3,
        gain: Fx::HALF,
    };
    for x in cx - half..=cx + half {
        let e = (x - (cx - half)).min(cx + half - x); // distance from the nearer end
        let u = Fx::from_ratio((x - cx) as i64, 24);
        let bump = (fbm_1d(seed, u, oct) * 4).floor_int() as i32;
        // The underside bulges: deepest in the middle, a lens at the ends.
        let depth = thick * (e.min(half)) / half.max(1);
        let depth = (thick / 3).max(depth + (fbm_1d(seed ^ 7, u * 2, oct) * 6).floor_int() as i32);
        let rim = (8 - e).max(0); // round the ends
        let y0 = top + bump + rim;
        c.column(x, y0, y0 + 8.min(depth), Op::Fill(skin));
        c.column(x, y0 + 8, y0 + depth, Op::Fill(body));
    }
    // Drips beneath.
    let drips = rng.int_in(2, 4 + half as i64 / 40) as i32;
    for _ in 0..drips {
        let x = cx + rng.int_in(-(half as i64) * 2 / 3, half as i64 * 2 / 3) as i32;
        let base = c.lowest_solid_near(x, top, top + thick * 2);
        let len = rng.int_in(thick as i64 / 2, thick as i64 * 3 / 2) as i32;
        c.spike_down(x, base, rng.int_in(4, 9) as i32, len, Op::Fill(body));
    }
    c.disc(cx, top + thick / 3 + 4, 5, Op::Fill(m::BEDROCK));
}

impl Canvas {
    /// The lowest solid row of column `x` within `y0..y1` (`y0` if there is none).
    pub fn lowest_solid_near(&self, x: i32, y0: i32, y1: i32) -> i32 {
        (y0..y1).rev().find(|&y| self.solid(x, y)).unwrap_or(y0)
    }
}

/// A hoodoo: a slim column of `body` rising `height` px from the ground at `x`, flaring at
/// its foot and capped with a wider, harder slab.
pub fn hoodoo(c: &mut Canvas, rng: &mut Pcg64, x: i32, height: i32, half: i32, body: MaterialId) {
    let ground = c.top(x);
    let top = ground - height;
    for y in top..ground + 6 {
        // Waisted: thinnest two-thirds of the way up, a flared foot.
        let k = (ground - y).max(0);
        let waist = if k < height / 4 {
            half + (height / 4 - k) / 3
        } else {
            half - (half / 3) * (k - height / 4) / (height * 3 / 4).max(1)
        };
        let wob = rng.int_in(-1, 1) as i32;
        for dx in -waist..=waist {
            c.apply(x + dx + wob / 2, y, Op::Add(body));
        }
    }
    let cap = half * 2 + rng.int_in(2, 8) as i32;
    c.ellipse(x, top, cap, rng.int_in(5, 9) as i32, Op::Fill(m::ROCK));
}

/// A ruined building standing on the ground at `x0..x0 + width`: concrete walls, floors
/// every `storey` px, window holes, and a broken roofline. Its foundation is sunk into the
/// ground so it never floats.
pub fn ruin(c: &mut Canvas, rng: &mut Pcg64, x0: i32, width: i32, height: i32, storey: i32) {
    let wall = 7;
    let ground = (x0..x0 + width).map(|x| c.top(x)).max().unwrap_or(c.h);
    let top = ground - height;
    // Foundation down to the lowest ground under it, then the shell.
    for x in x0..x0 + width {
        c.column(x, top, ground + 12, Op::Fill(m::CONCRETE));
    }
    // Hollow rooms, floor by floor.
    let mut fy = ground;
    while fy - storey > top + wall {
        let (ry0, ry1) = (fy - storey + wall, fy);
        for x in x0 + wall..x0 + width - wall {
            c.column(x, ry0, ry1, Op::Carve);
        }
        // A doorway or a hole in each side wall, so rooms connect to the outside.
        for side in [x0, x0 + width - wall] {
            if rng.chance(Fx::from_ratio(3, 5)) {
                let dh = (storey - wall - 4).clamp(14, 26);
                for x in side..side + wall {
                    c.column(x, fy - dh, fy, Op::Carve);
                }
            }
        }
        // A gap in the floor above, so a worm can climb through.
        let gx = x0 + wall + rng.int_in(0, (width - 2 * wall - 20).max(0) as i64) as i32;
        for x in gx..gx + 16 {
            c.column(x, ry0 - wall, ry0, Op::Carve);
        }
        fy -= storey;
    }
    // Broken roofline: bites out of the top corners and a few shell holes.
    for _ in 0..rng.int_in(2, 4) {
        let bx = x0 + rng.int_in(0, width as i64) as i32;
        let r = rng.int_in(10, 22) as i32;
        c.disc(bx, top + rng.int_in(-4, 20) as i32, r, Op::Carve);
    }
}

/// Underground halls (#469): wherever 2D fBm over the band `y_lo(x)..y_hi` (sampled every
/// `cell` px, stretched wider than tall) rises above `threshold`, carve a blob. The halls
/// thin out toward the band's top and bottom, so a crust remains over them.
#[allow(clippy::too_many_arguments)]
pub fn caverns(
    c: &mut Canvas,
    seed: u64,
    x_range: (i32, i32),
    y_lo: &dyn Fn(i32) -> i32,
    y_hi: i32,
    cell: i32,
    (wl_x, wl_y): (i64, i64),
    threshold: &dyn Fn(i32) -> Fx,
) {
    let oct = Octaves {
        count: 3,
        gain: Fx::HALF,
    };
    // The noise on a coarse grid (#648), interpolated per pixel: thresholding a smooth
    // field draws smooth outlines, where stamping a disc per cell drew scallops.
    let cell = cell.max(2);
    let g = 4i32;
    let (x0, x1) = (x_range.0.max(0), x_range.1.min(c.w));
    if x1 <= x0 || y_hi <= 0 {
        return;
    }
    let gw = ((x1 - x0) / g + 2) as usize;
    let gh = (y_hi / g + 2) as usize;
    let field: Vec<i64> = (0..gh)
        .flat_map(|j| (0..gw).map(move |i| (i, j)))
        .map(|(i, j)| {
            let (x, y) = (x0 + i as i32 * g, j as i32 * g);
            crate::noise::fbm_2d(
                seed,
                Fx::from_ratio(x as i64, wl_x),
                Fx::from_ratio(y as i64, wl_y),
                oct,
            )
            .raw()
        })
        .collect();
    let at = |i: usize, j: usize| field[j.min(gh - 1) * gw + i.min(gw - 1)];
    for x in x0..x1 {
        let top = y_lo(x).max(0);
        let th = threshold(x);
        let (gi, fx) = (((x - x0) / g) as usize, ((x - x0) % g) as i64);
        for y in top..y_hi.min(c.h) {
            let (gj, fy) = ((y / g) as usize, (y % g) as i64);
            let gg = g as i64;
            let top_row = at(gi, gj) * (gg - fx) + at(gi + 1, gj) * fx;
            let bot_row = at(gi, gj + 1) * (gg - fx) + at(gi + 1, gj + 1) * fx;
            let n = Fx::from_raw((top_row * (gg - fy) + bot_row * fy) / (gg * gg));
            // Fade the threshold up near the band's edges.
            let edge = (y - top).min(y_hi - y);
            let fade = Fx::from_ratio(
                (cell * 6 - edge).clamp(0, cell * 6) as i64,
                (cell * 12) as i64,
            );
            if n > th + fade {
                c.apply(x, y, Op::Carve);
            }
        }
    }
}

/// Stalactites and stalagmites in the halls under `x_range`: for every `every` px of
/// width, find a ceiling and a floor in the column below `from(x)` and hang or raise a spike.
pub fn formations(
    c: &mut Canvas,
    rng: &mut Pcg64,
    x_range: (i32, i32),
    from: &dyn Fn(i32) -> i32,
    to: i32,
    every: i32,
    mat: MaterialId,
) {
    let mut x = x_range.0;
    while x < x_range.1 {
        let xx = x + rng.int_in(0, every.max(1) as i64 - 1) as i32;
        let y0 = from(xx);
        let mut y = y0;
        while y < to {
            if c.solid(xx, y) && !c.solid(xx, y + 1) {
                // A ceiling: find the floor below it.
                let floor = (y + 2..to + 40).find(|&f| c.solid(xx, f)).unwrap_or(to);
                let room = floor - y;
                if room > 40 {
                    let len = rng.int_in(8, (room / 3).max(9) as i64) as i32;
                    c.spike_down(xx, y + 1, rng.int_in(3, 6) as i32, len, Op::Add(mat));
                    if rng.chance(Fx::HALF) {
                        let up = rng.int_in(5, (room / 4).max(6) as i64) as i32;
                        c.spike_up(
                            xx + rng.int_in(-6, 6) as i32,
                            floor - 1,
                            rng.int_in(3, 6) as i32,
                            up,
                            Op::Add(mat),
                        );
                    }
                }
                y = floor;
            }
            y += 1;
        }
        x += every;
    }
}

/// Relief (#728): reshape the band round the surface with a 2D field, so the land folds
/// over itself: shelves jutting from slopes, cantilevered lips, undercut faces and hollows
/// under the turf, anywhere, not only at steep drops.
///
/// A pixel `d` px below the surface line (`surface[x]`; negative above it) is solid where
/// `d + amp(x) · n > 0`, `n` being domain-warped fBm in `[-1, 1]`, stretched sideways
/// (`wl_x` ≫ `wl_y`) so what it adds and cuts lies in shelves. It only acts within
/// `amp(x)` of the line: ground is added as `fill` into air, and carved out of anything
/// but bedrock, liquids and built materials. Afterwards, [`Canvas::drop_loose`] clears
/// what it left hanging.
pub fn relief(
    c: &mut Canvas,
    seed: u64,
    surface: &[Option<i32>],
    amp: &dyn Fn(i32) -> i32,
    (wl_x, wl_y): (i64, i64),
    fill: MaterialId,
) {
    let oct = Octaves {
        count: 3,
        gain: Fx::HALF,
    };
    let w = c.w.min(surface.len() as i32);
    // The rows the band can reach.
    let (mut y_min, mut y_max) = (c.h, 0);
    for x in 0..w {
        if let Some(t) = surface[x as usize] {
            let a = amp(x).max(0);
            y_min = y_min.min(t - a);
            y_max = y_max.max(t + a);
        }
    }
    let (y_min, y_max) = (y_min.max(0), y_max.min(c.h - 1));
    if y_max <= y_min {
        return;
    }
    // The field on an 8 px grid (its shelves are tens of px tall), interpolated per pixel
    // (smooth outlines, #648), and only evaluated near the band.
    let g = 8i32;
    let gw = (w / g + 2) as usize;
    let gh = ((y_max - y_min) / g + 2) as usize;
    // Each grid column's reach: the band of the columns it interpolates for.
    let reach: Vec<(i32, i32)> = (0..gw as i32)
        .map(|i| {
            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
            for x in ((i - 1) * g).max(0)..((i + 1) * g + 1).min(w) {
                if let Some(t) = surface[x as usize] {
                    let a = amp(x).max(0);
                    lo = lo.min(t - a - g);
                    hi = hi.max(t + a + g);
                }
            }
            (lo, hi)
        })
        .collect();
    let warp = |x: i32, y: i32, s: u64| {
        crate::noise::fbm_2d(
            s,
            Fx::from_ratio(x as i64, 260),
            Fx::from_ratio(y as i64, 180),
            oct,
        )
    };
    let field: Vec<i64> = (0..gh)
        .flat_map(|j| (0..gw).map(move |i| (i, j)))
        .map(|(i, j)| {
            let (x, y) = (i as i32 * g, y_min + j as i32 * g);
            let (lo, hi) = reach[i];
            if y < lo || y > hi {
                return 0;
            }
            // Warp: a slow wander, so shelves bend and break rather than run ruler-straight.
            let u = Fx::from_int(x) + warp(x, y, seed ^ 0xA1) * 70;
            let v = Fx::from_int(y) + warp(x, y, seed ^ 0xB2) * 28;
            crate::noise::fbm_2d(seed, u / Fx::from_i64(wl_x), v / Fx::from_i64(wl_y), oct).raw()
        })
        .collect();
    let at = |i: usize, j: usize| field[j.min(gh - 1) * gw + i.min(gw - 1)];
    for x in 0..w {
        let Some(t) = surface[x as usize] else {
            continue;
        };
        let a = amp(x);
        if a <= 0 {
            continue;
        }
        let (gi, fx) = ((x / g) as usize, (x % g) as i64);
        for y in (t - a).max(y_min)..=(t + a).min(y_max) {
            let (gj, fy) = (((y - y_min) / g) as usize, ((y - y_min) % g) as i64);
            let gg = g as i64;
            let top_row = at(gi, gj) * (gg - fx) + at(gi + 1, gj) * fx;
            let bot_row = at(gi, gj + 1) * (gg - fx) + at(gi + 1, gj + 1) * fx;
            let n = Fx::from_raw((top_row * (gg - fy) + bot_row * fy) / (gg * gg));
            // Signed: positive means solid.
            let s = Fx::from_int(y - t) + n * a;
            let here = c.get(x, y);
            let built = here == m::BEDROCK
                || here == m::WATER
                || here == m::LAVA
                || here == m::GIRDER
                || here == m::CONCRETE;
            if s > Fx::ZERO {
                if here == m::AIR {
                    c.set(x, y, fill);
                }
            } else if here != m::AIR && !built {
                c.set(x, y, m::AIR);
            }
        }
    }
}

impl Canvas {
    /// Clear every body of ground that nothing holds up (#728): not touching the bottom
    /// row and holding no bedrock, whatever its size. Generators run it after shaping, so
    /// nothing hangs in the air without an anchor (it would fall at the first crater).
    pub fn drop_loose(&mut self) {
        let (w, h) = (self.w as usize, self.h as usize);
        let ground = |c: MaterialId| c != m::AIR && c != m::WATER && c != m::LAVA;
        let mut seen = vec![false; w * h];
        let mut stack: Vec<usize> = Vec::new();
        let mut comp: Vec<usize> = Vec::new();
        for start in 0..w * h {
            if seen[start] || !ground(self.cells[start]) {
                continue;
            }
            seen[start] = true;
            stack.push(start);
            comp.clear();
            let mut keep = false;
            while let Some(i) = stack.pop() {
                comp.push(i);
                let (x, y) = (i % w, i / w);
                if y + 1 == h || self.cells[i] == m::BEDROCK {
                    keep = true;
                }
                let mut near = [usize::MAX; 4];
                if x > 0 {
                    near[0] = i - 1;
                }
                if x + 1 < w {
                    near[1] = i + 1;
                }
                if y > 0 {
                    near[2] = i - w;
                }
                if y + 1 < h {
                    near[3] = i + w;
                }
                for j in near {
                    if j != usize::MAX && !seen[j] && ground(self.cells[j]) {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
            if !keep {
                for &i in &comp {
                    self.cells[i] = m::AIR;
                }
            }
        }
    }

    /// Carve a chamber (#728): an ellipse of air whose lower part is filled back with
    /// `floor` up to a level floor `rise` px under its middle, so a mole can stand and walk
    /// across it.
    pub fn chamber(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, rise: i32, floor: MaterialId) {
        self.ellipse(cx, cy, rx, ry, Op::Carve);
        let level = cy + rise;
        for x in cx - rx..=cx + rx {
            self.column(x, level, cy + ry + 1, Op::Add(floor));
        }
    }
}

/// A spire (#728): a tall tapering tower of `body` rising `height` px from `base_y` at `x`,
/// `half` px wide at its foot with a buttressed footing sunk into the ground, its edges
/// wandering. `peak`: it ends in a point; else in a small flat top a mole can stand on.
#[allow(clippy::too_many_arguments)]
pub fn spire(
    c: &mut Canvas,
    seed: u64,
    x: i32,
    base_y: i32,
    height: i32,
    half: i32,
    peak: bool,
    body: MaterialId,
) {
    let oct = Octaves {
        count: 2,
        gain: Fx::HALF,
    };
    let height = height.max(8);
    let tip = if peak { 1 } else { (half / 3).max(7) };
    // The footing: flaring out and down into the ground.
    for k in 0..=half {
        let hw = half + k;
        for dx in -hw..=hw {
            c.apply(x + dx, base_y + k, Op::Add(body));
        }
    }
    for k in 0..=height {
        let y = base_y - k;
        // Stout: tapering to a third of its foot over most of its height, then closing
        // in at the top (to a point, or a little table).
        let t = Fx::from_ratio(k as i64, height as i64);
        let trunk = Fx::ONE - t * 2 / 3;
        let close = (Fx::ONE - t) * 6;
        let hw = (trunk.min(close) * half).floor_int() as i32;
        let hw = hw.max(tip);
        let wob =
            (fbm_1d(seed, Fx::from_ratio(y as i64, 22), oct) * (half / 4 + 1)).floor_int() as i32;
        let lean =
            (fbm_1d(seed ^ 5, Fx::from_ratio(y as i64, 90), oct) * (half / 2)).floor_int() as i32;
        for dx in -hw..=hw {
            c.apply(
                x + dx + lean + if dx < 0 { wob } else { -wob / 2 },
                y,
                Op::Add(body),
            );
        }
    }
}
