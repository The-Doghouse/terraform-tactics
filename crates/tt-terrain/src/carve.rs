//! Destruction and deposition (§5.2). All shapes are integer-exact.

use crate::grid::Terrain;
use crate::material::MaterialFlags;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::isqrt_u128;
use tt_proto::{IVec2, MaterialId};

/// What an edit touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AffectedRegion {
    /// Inclusive top-left of the clipped bounding box.
    pub min: IVec2,
    /// Exclusive bottom-right.
    pub max: IVec2,
    /// Pixels whose material changed.
    pub changed: u32,
}

impl AffectedRegion {
    /// Nothing changed.
    pub fn is_empty(&self) -> bool {
        self.changed == 0
    }

    /// Smallest region containing both.
    pub fn union(self, o: AffectedRegion) -> AffectedRegion {
        if self.changed == 0 {
            return o;
        }
        if o.changed == 0 {
            return self;
        }
        AffectedRegion {
            min: IVec2::new(self.min.x.min(o.min.x), self.min.y.min(o.min.y)),
            max: IVec2::new(self.max.x.max(o.max.x), self.max.y.max(o.max.y)),
            changed: self.changed + o.changed,
        }
    }
}

/// Which existing pixels a paint may overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PaintMode {
    /// Only air (snow accumulation, girders that must not eat terrain).
    OnlyAir,
    /// Air and destructible materials (bridges, concrete donkey rubble).
    ReplaceDestructible,
    /// Everything, including indestructible (mapgen/editor only).
    Any,
}

/// A 1-bit stencil for [`Terrain::paint_mask`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mask {
    width: u32,
    height: u32,
    bits: Vec<u64>,
}

impl Mask {
    /// All-clear mask.
    pub fn new(width: u32, height: u32) -> Mask {
        let words = (width as usize * height as usize).div_ceil(64);
        Mask {
            width,
            height,
            bits: alloc::vec![0; words],
        }
    }

    /// Mask from a predicate.
    pub fn from_fn(width: u32, height: u32, mut f: impl FnMut(u32, u32) -> bool) -> Mask {
        let mut m = Mask::new(width, height);
        for y in 0..height {
            for x in 0..width {
                if f(x, y) {
                    m.set(x, y, true);
                }
            }
        }
        m
    }

    /// Width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Set or clear a bit (ignored out of range).
    pub fn set(&mut self, x: u32, y: u32, v: bool) {
        if x < self.width && y < self.height {
            let i = (y * self.width + x) as usize;
            if v {
                self.bits[i / 64] |= 1 << (i % 64);
            } else {
                self.bits[i / 64] &= !(1 << (i % 64));
            }
        }
    }

    /// Read a bit (false out of range).
    pub fn get(&self, x: u32, y: u32) -> bool {
        x < self.width && y < self.height && {
            let i = (y * self.width + x) as usize;
            self.bits[i / 64] & (1 << (i % 64)) != 0
        }
    }
}

/// Accumulates spans for one edit and finalizes metadata once.
struct Edit<'a> {
    t: &'a mut Terrain,
    lut: [u8; 256],
    region: AffectedRegion,
    min: IVec2,
    max: IVec2,
}

impl<'a> Edit<'a> {
    fn new(t: &'a mut Terrain, lut: [u8; 256]) -> Self {
        Edit {
            t,
            lut,
            region: AffectedRegion::default(),
            min: IVec2::new(i32::MAX, i32::MAX),
            max: IVec2::new(i32::MIN, i32::MIN),
        }
    }

    /// Apply to `x0..=x1` on row `y`, clipped to bounds.
    #[inline]
    fn span(&mut self, y: i32, x0: i32, x1: i32) {
        if y < 0 || y >= self.t.height() as i32 {
            return;
        }
        let x0 = x0.max(0);
        let x1 = x1.min(self.t.width() as i32 - 1);
        if x0 > x1 {
            return;
        }
        let lut = &self.lut;
        let n = self
            .t
            .write_span(y as u32, x0 as u32, x1 as u32, |o| lut[o as usize]);
        if n > 0 {
            self.region.changed += n;
            self.min = IVec2::new(self.min.x.min(x0), self.min.y.min(y));
            self.max = IVec2::new(self.max.x.max(x1 + 1), self.max.y.max(y + 1));
        }
    }

    fn finish(self) -> AffectedRegion {
        if self.region.changed == 0 {
            return AffectedRegion::default();
        }
        self.t.refresh_coarse(self.min, self.max);
        AffectedRegion {
            min: self.min,
            max: self.max,
            changed: self.region.changed,
        }
    }
}

impl Terrain {
    fn carve_lut(&self) -> [u8; 256] {
        core::array::from_fn(|i| {
            if self
                .material_flags(MaterialId(i as u8))
                .contains(MaterialFlags::DESTRUCTIBLE)
            {
                0
            } else {
                i as u8
            }
        })
    }

    fn paint_lut(&self, m: MaterialId, mode: PaintMode) -> [u8; 256] {
        core::array::from_fn(|i| {
            let replace = match mode {
                PaintMode::OnlyAir => i == 0,
                PaintMode::ReplaceDestructible => {
                    i == 0
                        || self
                            .material_flags(MaterialId(i as u8))
                            .contains(MaterialFlags::DESTRUCTIBLE)
                }
                PaintMode::Any => true,
            };
            if replace {
                m.0
            } else {
                i as u8
            }
        })
    }

    fn disk(&mut self, lut: [u8; 256], c: IVec2, radius: u32) -> AffectedRegion {
        let r = radius as i64;
        let mut e = Edit::new(self, lut);
        for dy in -r..=r {
            let hw = isqrt_u128((r * r - dy * dy) as u128) as i64;
            e.span(
                c.y + dy as i32,
                (c.x as i64 - hw) as i32,
                (c.x as i64 + hw) as i32,
            );
        }
        e.finish()
    }

    /// Remove destructible material in the disk `(x-cx)² + (y-cy)² <= r²` (§5.2).
    pub fn carve_circle(&mut self, center: IVec2, radius: u32) -> AffectedRegion {
        let lut = self.carve_lut();
        self.disk(lut, center, radius)
    }

    /// Paint `m` into the disk, subject to `mode`.
    pub fn paint_circle(
        &mut self,
        center: IVec2,
        radius: u32,
        m: MaterialId,
        mode: PaintMode,
    ) -> AffectedRegion {
        let lut = self.paint_lut(m, mode);
        self.disk(lut, center, radius)
    }

    fn capsule(&mut self, lut: [u8; 256], a: IVec2, b: IVec2, radius: u32) -> AffectedRegion {
        let r = radius as i64;
        let (ax, ay, bx, by) = (a.x as i64, a.y as i64, b.x as i64, b.y as i64);
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;
        let inside = |x: i64, y: i64| -> bool {
            let (px, py) = (x - ax, y - ay);
            let t = px * dx + py * dy;
            if len2 == 0 || t <= 0 {
                px * px + py * py <= r * r
            } else if t >= len2 {
                let (qx, qy) = (x - bx, y - by);
                qx * qx + qy * qy <= r * r
            } else {
                // dist² · len2 = |p|² · len2 − t²  (exact in i128)
                let d2l = (px * px + py * py) as i128 * len2 as i128 - (t as i128) * (t as i128);
                d2l <= (r * r) as i128 * len2 as i128
            }
        };
        let (x_lo, x_hi) = (ax.min(bx) - r, ax.max(bx) + r);
        let mut e = Edit::new(self, lut);
        for y in (ay.min(by) - r)..=(ay.max(by) + r) {
            // Convex: one run per row. Find its ends.
            let Some(x0) = (x_lo..=x_hi).find(|&x| inside(x, y)) else {
                continue;
            };
            let x1 = (x0..=x_hi).rev().find(|&x| inside(x, y)).unwrap_or(x0);
            e.span(y as i32, x0 as i32, x1 as i32);
        }
        e.finish()
    }

    /// Remove destructible material within `radius` of segment `a–b` (tunnels: drill,
    /// blowtorch). A zero-length segment is a circle.
    pub fn carve_capsule(&mut self, a: IVec2, b: IVec2, radius: u32) -> AffectedRegion {
        let lut = self.carve_lut();
        self.capsule(lut, a, b, radius)
    }

    /// Paint `m` within `radius` of segment `a–b` (girders, bridges).
    pub fn paint_capsule(
        &mut self,
        a: IVec2,
        b: IVec2,
        radius: u32,
        m: MaterialId,
        mode: PaintMode,
    ) -> AffectedRegion {
        let lut = self.paint_lut(m, mode);
        self.capsule(lut, a, b, radius)
    }

    fn poly(&mut self, lut: [u8; 256], points: &[IVec2]) -> AffectedRegion {
        if points.len() < 3 {
            return AffectedRegion::default();
        }
        let y_min = points.iter().map(|p| p.y).min().unwrap_or(0);
        let y_max = points.iter().map(|p| p.y).max().unwrap_or(0);
        let mut xs: Vec<i64> = Vec::new();
        let mut e = Edit::new(self, lut);
        for y in y_min..y_max {
            // Scanline through pixel centres: Y = y + 0.5, doubled to stay integral.
            let sy = 2 * y as i64 + 1;
            xs.clear();
            for i in 0..points.len() {
                let (p, q) = (points[i], points[(i + 1) % points.len()]);
                let (y0, y1) = (2 * p.y as i64, 2 * q.y as i64);
                if (y0 <= sy) != (y1 <= sy) {
                    // Crossing X (doubled) = 2x0 + (sy − y0)(2x1 − 2x0)/(y1 − y0); first pixel
                    // whose centre is right of it: ceil((X − 1) / 2), computed exactly.
                    let num = 2 * p.x as i64 * (y1 - y0) + (sy - y0) * 2 * (q.x - p.x) as i64;
                    let den = y1 - y0;
                    let (num, den) = if den < 0 { (-num, -den) } else { (num, den) };
                    // ceil((num/den − 1) / 2) = ceil((num − den) / (2 den))
                    xs.push(
                        (num - den).div_euclid(2 * den)
                            + ((num - den).rem_euclid(2 * den) != 0) as i64,
                    );
                }
            }
            xs.sort_unstable();
            for &[l, r] in xs.as_chunks::<2>().0 {
                if r > l {
                    e.span(y, l as i32, r as i32 - 1);
                }
            }
        }
        e.finish()
    }

    /// Remove destructible material inside a simple or self-intersecting polygon (even-odd
    /// rule, pixel-centre sampling).
    pub fn carve_poly(&mut self, points: &[IVec2]) -> AffectedRegion {
        let lut = self.carve_lut();
        self.poly(lut, points)
    }

    /// Paint `m` inside a polygon.
    pub fn paint_poly(
        &mut self,
        points: &[IVec2],
        m: MaterialId,
        mode: PaintMode,
    ) -> AffectedRegion {
        let lut = self.paint_lut(m, mode);
        self.poly(lut, points)
    }

    /// Paint `m` wherever `mask` is set, with the mask's top-left at `origin` (§5.2).
    pub fn paint_mask(
        &mut self,
        origin: IVec2,
        mask: &Mask,
        m: MaterialId,
        mode: PaintMode,
    ) -> AffectedRegion {
        let lut = self.paint_lut(m, mode);
        let mut e = Edit::new(self, lut);
        for my in 0..mask.height() {
            let mut mx = 0;
            while mx < mask.width() {
                if !mask.get(mx, my) {
                    mx += 1;
                    continue;
                }
                let start = mx;
                while mx < mask.width() && mask.get(mx, my) {
                    mx += 1;
                }
                let y = origin.y + my as i32;
                e.span(y, origin.x + start as i32, origin.x + mx as i32 - 1);
            }
        }
        e.finish()
    }
}
