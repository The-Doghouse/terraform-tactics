//! Collision queries (§5.3).

use crate::grid::{Terrain, CELL};
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::IVec2;

/// Surface normals are quantized to this many directions so tiny edits don't jitter them.
pub const NORMAL_DIRECTIONS: u8 = 64;

/// A quantized surface normal pointing **out of** the solid (towards air).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Normal {
    /// Direction index `0..64`; 0 = +x, 16 = +y (down), 48 = −y (up).
    pub dir: u8,
    /// Unit vector for `dir`.
    pub vec: Vec2Fx,
}

impl Normal {
    /// Quantize a (non-zero) direction vector.
    pub fn from_vector(v: Vec2Fx) -> Option<Normal> {
        if v == Vec2Fx::ZERO {
            return None;
        }
        // k = round(angle · 64 / 2π) mod 64
        let k = (v.angle() * NORMAL_DIRECTIONS as i32 / Fx::TAU)
            .round_int()
            .rem_euclid(NORMAL_DIRECTIONS as i64) as u8;
        Some(Normal::from_dir(k))
    }

    /// The normal for direction index `dir` (taken mod 64).
    pub fn from_dir(dir: u8) -> Normal {
        let dir = dir % NORMAL_DIRECTIONS;
        let angle = Fx::TAU * dir as i32 / NORMAL_DIRECTIONS as i32;
        Normal {
            dir,
            vec: Vec2Fx::from_angle(angle),
        }
    }
}

/// First solid pixel along a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RayHit {
    /// The solid pixel.
    pub pixel: IVec2,
    /// The last non-solid pixel before it (where to place something), or `pixel` if the
    /// segment started inside solid.
    pub before: IVec2,
    /// Pixel steps taken from the start.
    pub steps: u32,
}

/// Result of [`Terrain::swept_circle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SweepHit {
    /// Fraction of the path travelled before contact, `[0, 1]`.
    pub t: Fx,
    /// Circle centre at contact (free position, just before overlap).
    pub pos: Vec2Fx,
    /// Contact normal (out of the terrain), if determinable.
    pub normal: Option<Normal>,
    /// The circle already overlapped terrain at `from`.
    pub started_inside: bool,
}

/// Pixel centre `(x + ½, y + ½)` as raw Q32.
#[inline]
fn centre_raw(p: i32) -> i128 {
    ((p as i128) << 32) + (1 << 31)
}

impl Terrain {
    /// First solid pixel on the supercover-free Bresenham line from `a` to `b` inclusive
    /// (DDA, §5.3). Empty 8×8 cells are recognized from the coarse mask without touching
    /// pixel memory.
    pub fn first_solid_along(&self, a: IVec2, b: IVec2) -> Option<RayHit> {
        let (mut x, mut y) = (a.x, a.y);
        let dx = (b.x - a.x).abs();
        let dy = -(b.y - a.y).abs();
        let sx = if a.x < b.x { 1 } else { -1 };
        let sy = if a.y < b.y { 1 } else { -1 };
        let mut err = dx + dy;
        let mut prev = a;
        let mut steps = 0;
        loop {
            let solid = if self.in_bounds(x, y) {
                self.cell_occupied_at(x as u32, y as u32) && self.is_solid(x, y)
            } else {
                self.oob_solid(x, y)
            };
            if solid {
                return Some(RayHit {
                    pixel: IVec2::new(x, y),
                    before: prev,
                    steps,
                });
            }
            if x == b.x && y == b.y {
                return None;
            }
            prev = IVec2::new(x, y);
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
            steps += 1;
        }
    }

    /// [`Terrain::first_solid_along`] for sub-pixel endpoints (floored).
    pub fn first_solid_along_fx(&self, a: Vec2Fx, b: Vec2Fx) -> Option<RayHit> {
        let p = |v: Vec2Fx| IVec2::new(v.x.floor_int() as i32, v.y.floor_int() as i32);
        self.first_solid_along(p(a), p(b))
    }

    /// Does the disk of radius `r` at `c` contain the centre of any solid pixel?
    pub fn circle_overlaps(&self, c: Vec2Fx, r: Fx) -> bool {
        let (cx, cy, rr) = (c.x.raw() as i128, c.y.raw() as i128, r.raw() as i128);
        let r2 = rr * rr;
        let (x0, x1) = ((c.x - r).floor_int() as i32, (c.x + r).floor_int() as i32);
        let (y0, y1) = ((c.y - r).floor_int() as i32, (c.y + r).floor_int() as i32);
        for y in y0..=y1 {
            let dy = centre_raw(y) - cy;
            let dy2 = dy * dy;
            if dy2 > r2 {
                continue;
            }
            // i64 so a window touching `i32::MAX` can't overflow and wrap forever (#169).
            let mut x = x0 as i64;
            while x <= x1 as i64 {
                let xi = x as i32;
                // Skip whole empty coarse cells.
                if self.in_bounds(xi, y) && !self.cell_occupied_at(xi as u32, y as u32) {
                    x = (x / CELL as i64 + 1) * CELL as i64;
                    continue;
                }
                let dx = centre_raw(xi) - cx;
                if dx * dx + dy2 <= r2 && self.is_solid(xi, y) {
                    return true;
                }
                x += 1;
            }
        }
        false
    }

    /// Contact normal for a circle at `c`: the sum of vectors from nearby solid pixel centres
    /// to `c` (within `r + 2`), quantized. Robust on corners and thin features.
    pub fn contact_normal(&self, c: Vec2Fx, r: Fx) -> Option<Normal> {
        let reach = r + Fx::TWO;
        let (cx, cy, rr) = (c.x.raw() as i128, c.y.raw() as i128, reach.raw() as i128);
        let (mut sx, mut sy) = (0i128, 0i128);
        for y in (c.y - reach).floor_int() as i32..=(c.y + reach).floor_int() as i32 {
            for x in (c.x - reach).floor_int() as i32..=(c.x + reach).floor_int() as i32 {
                let (dx, dy) = (cx - centre_raw(x), cy - centre_raw(y));
                if dx * dx + dy * dy <= rr * rr && self.is_solid(x, y) {
                    // Weight by pixel-unit offsets (scaled down to keep sums small).
                    sx += dx >> 16;
                    sy += dy >> 16;
                }
            }
        }
        let clamp = |v: i128| v.clamp(i64::MIN as i128 >> 1, i64::MAX as i128 >> 1) as i64;
        Normal::from_vector(Vec2Fx::new(
            Fx::from_raw(clamp(sx)),
            Fx::from_raw(clamp(sy)),
        ))
    }

    /// Sweep a circle from `from` to `to` and report the first contact (§5.3).
    ///
    /// Samples the path every ≤ ½ px (so no solid pixel centre can be tunnelled through),
    /// then refines the contact with 10 bisection steps (1/1024 of a sample). Deterministic
    /// and allocation-free.
    pub fn swept_circle(&self, from: Vec2Fx, to: Vec2Fx, r: Fx) -> Option<SweepHit> {
        if self.circle_overlaps(from, r) {
            return Some(SweepHit {
                t: Fx::ZERO,
                pos: from,
                normal: self.contact_normal(from, r),
                started_inside: true,
            });
        }
        let delta = to - from;
        let len = delta.length();
        if len.is_zero() {
            return None;
        }
        // Number of samples: ceil(len / 0.5px), at least 1.
        let n = (len * 2).ceil_int().max(1) as i32;
        let at = |t: Fx| from + delta * t;
        let mut lo = Fx::ZERO;
        for i in 1..=n {
            let t = Fx::from_ratio(i as i64, n as i64);
            if self.circle_overlaps(at(t), r) {
                let mut hi = t;
                for _ in 0..10 {
                    let mid = Fx::from_raw(lo.raw() + ((hi.raw() - lo.raw()) >> 1));
                    if self.circle_overlaps(at(mid), r) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let pos = at(lo);
                return Some(SweepHit {
                    t: lo,
                    pos,
                    normal: self.contact_normal(pos, r),
                    started_inside: false,
                });
            }
            lo = t;
        }
        None
    }

    /// Surface normal at pixel `(x, y)` from a 5×5 Sobel operator over solidity (§5.3),
    /// quantized to 64 directions. `None` where the field is flat (deep inside solid or air).
    pub fn normal_at(&self, x: i32, y: i32) -> Option<Normal> {
        // Separable 5×5 Sobel: smoothing [1 4 6 4 1] × derivative [−1 −2 0 2 1].
        const S: [i64; 5] = [1, 4, 6, 4, 1];
        const D: [i64; 5] = [-1, -2, 0, 2, 1];
        let (mut gx, mut gy) = (0i64, 0i64);
        for j in 0..5 {
            for i in 0..5 {
                if self.is_solid(x + i as i32 - 2, y + j as i32 - 2) {
                    gx += D[i] * S[j];
                    gy += S[i] * D[j];
                }
            }
        }
        // Gradient points into solid; the normal points out.
        Normal::from_vector(Vec2Fx::new(
            Fx::from_int(-gx as i32),
            Fx::from_int(-gy as i32),
        ))
    }
}

#[cfg(test)]
mod overflow_tests {
    use super::*;

    #[test]
    fn circles_at_the_edge_of_i32_dont_overflow() {
        // #169: a window ending at i32::MAX used to overflow `x += 1` (debug panic, release
        // infinite loop).
        let t = Terrain::new(64, 64, &crate::MaterialTable::standard());
        let c = Vec2Fx::new(Fx::from_int(i32::MAX - 1), Fx::from_int(10));
        assert!(!t.circle_overlaps(c, Fx::from_int(5)));
        let c = Vec2Fx::new(Fx::from_int(i32::MIN + 1), Fx::from_int(i32::MIN + 1));
        assert!(!t.circle_overlaps(c, Fx::from_int(5)));
    }
}
