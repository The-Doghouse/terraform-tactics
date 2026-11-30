//! CPU signed-distance field for terrain edges (presentation only, §5.4).
//!
//! For each chunk we compute, per pixel, the signed distance to the solid/air boundary using a
//! two-pass 3-4 chamfer transform over the chunk plus a [`HALO`]-pixel border (so distances
//! are correct across chunk seams up to the encoded range). Positive = inside terrain.
//!
//! Encoding (R8Unorm): `v = 128 + sd · SCALE`, clamped, so the field spans ±[`RANGE_PX`].

use tt_terrain::{Terrain, CHUNK};

/// Halo around each chunk; distances beyond this are clamped.
pub const HALO: i32 = 22;
/// Encoded units per pixel of distance.
pub const SCALE: f32 = 6.0;
/// Representable distance range in pixels.
pub const RANGE_PX: f32 = 127.0 / SCALE;

const W: usize = CHUNK as usize + 2 * HALO as usize;
const INF: u16 = u16::MAX / 2;

/// Reusable scratch for [`chunk_sdf`] (avoids per-chunk allocation).
pub struct SdfScratch {
    solid: Vec<bool>,
    inside: Vec<u16>,
    outside: Vec<u16>,
}

impl Default for SdfScratch {
    fn default() -> Self {
        SdfScratch {
            solid: vec![false; W * W],
            inside: vec![0; W * W],
            outside: vec![0; W * W],
        }
    }
}

fn chamfer(d: &mut [u16]) {
    // Forward pass (rows top→bottom, using the row above).
    for y in 0..W {
        let (above, rest) = d.split_at_mut(y * W);
        let row = &mut rest[..W];
        if y > 0 {
            let up = &above[(y - 1) * W..y * W];
            for x in 0..W {
                let mut v = row[x].min(up[x] + 3);
                if x > 0 {
                    v = v.min(up[x - 1] + 4);
                }
                if x + 1 < W {
                    v = v.min(up[x + 1] + 4);
                }
                row[x] = v;
            }
        }
        for x in 1..W {
            row[x] = row[x].min(row[x - 1] + 3);
        }
    }
    // Backward pass (rows bottom→top, using the row below).
    for y in (0..W).rev() {
        let (head, below) = d.split_at_mut((y + 1) * W);
        let row = &mut head[y * W..];
        if y + 1 < W {
            let dn = &below[..W];
            for x in 0..W {
                let mut v = row[x].min(dn[x] + 3);
                if x > 0 {
                    v = v.min(dn[x - 1] + 4);
                }
                if x + 1 < W {
                    v = v.min(dn[x + 1] + 4);
                }
                row[x] = v;
            }
        }
        for x in (0..W - 1).rev() {
            row[x] = row[x].min(row[x + 1] + 3);
        }
    }
}

/// Compute the encoded SDF of chunk `(cx, cy)` into `out` (128×128, row-major).
/// Falling debris as the renderer stamps it into the terrain textures (§5.2): the bitmap's
/// integer top-left and its row-major material ids (0 = not part of the body).
#[derive(Clone, Copy, Debug)]
pub struct DebrisView<'a> {
    /// Left column, px.
    pub x: i32,
    /// Top row, px.
    pub y: i32,
    /// Bitmap width, px.
    pub w: u32,
    /// Bitmap height, px.
    pub h: u32,
    /// Row-major material ids.
    pub pixels: &'a [u8],
}

impl DebrisView<'_> {
    /// Material at world `(x, y)`, or 0 outside the body.
    pub fn at(&self, x: i32, y: i32) -> u8 {
        let (lx, ly) = (x - self.x, y - self.y);
        if lx < 0 || ly < 0 || lx >= self.w as i32 || ly >= self.h as i32 {
            return 0;
        }
        self.pixels[ly as usize * self.w as usize + lx as usize]
    }

    /// Whether the body overlaps the world rect `[x0, x1) × [y0, y1)`.
    pub fn overlaps(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
        self.x < x1 && self.x + self.w as i32 > x0 && self.y < y1 && self.y + self.h as i32 > y0
    }
}

/// Edge SDF for chunk `(cx, cy)` of `t`, with falling `debris` counted as solid.
pub fn chunk_sdf(
    t: &Terrain,
    debris: &[DebrisView<'_>],
    cx: u32,
    cy: u32,
    s: &mut SdfScratch,
    out: &mut [u8],
) {
    let ox = (cx * CHUNK) as i32 - HALO;
    let oy = (cy * CHUNK) as i32 - HALO;
    // Fill the solidity window. In-bounds rows are read as contiguous runs straight from
    // chunk storage (one bounds decision per run, not per pixel).
    let (tw, th) = (t.width() as i32, t.height() as i32);
    for y in 0..W {
        let wy = oy + y as i32;
        let row = &mut s.solid[y * W..(y + 1) * W];
        if wy < 0 || wy >= th {
            for (x, v) in row.iter_mut().enumerate() {
                *v = !t.material_at(ox + x as i32, wy).is_air();
            }
            continue;
        }
        let mut x = 0usize;
        while x < W {
            let wx = ox + x as i32;
            if wx < 0 || wx >= tw {
                row[x] = !t.material_at(wx, wy).is_air();
                x += 1;
                continue;
            }
            // Run to the end of this chunk row (or the window / map edge).
            let c = (wy as u32 / CHUNK) * t.chunks_x() + wx as u32 / CHUNK;
            let lx = wx as u32 % CHUNK;
            let run = ((CHUNK - lx) as usize).min(W - x).min((tw - wx) as usize);
            let base = ((wy as u32 % CHUNK) * CHUNK + lx) as usize;
            let src = &t.chunk_pixels(c as usize)[base..base + run];
            for (dst, &p) in row[x..x + run].iter_mut().zip(src) {
                *dst = p != 0;
            }
            x += run;
        }
    }
    for d in debris {
        if !d.overlaps(ox, oy, ox + W as i32, oy + W as i32) {
            continue;
        }
        for y in 0..W {
            for x in 0..W {
                if d.at(ox + x as i32, oy + y as i32) != 0 {
                    s.solid[y * W + x] = true;
                }
            }
        }
    }
    for i in 0..W * W {
        s.inside[i] = if s.solid[i] { INF } else { 0 };
        s.outside[i] = if s.solid[i] { 0 } else { INF };
    }
    chamfer(&mut s.inside);
    chamfer(&mut s.outside);
    let h = HALO as usize;
    for y in 0..CHUNK as usize {
        for x in 0..CHUNK as usize {
            let i = (y + h) * W + (x + h);
            // Chamfer units are 1/3 px. Boundary sits half a pixel from each adjacent centre.
            let sd = if s.solid[i] {
                s.inside[i] as f32 / 3.0 - 0.5
            } else {
                -(s.outside[i] as f32 / 3.0 - 0.5)
            };
            out[y * CHUNK as usize + x] = (128.0 + sd * SCALE).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::IVec2;
    use tt_terrain::{materials as m, MaterialTable};

    fn decode(v: u8) -> f32 {
        (v as f32 - 128.0) / SCALE
    }

    #[test]
    fn flat_ground_distances() {
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        t.fill_with(|_, y| if y >= 100 { m::SOIL } else { m::AIR });
        let mut s = SdfScratch::default();
        let mut out = vec![0u8; (CHUNK * CHUNK) as usize];
        chunk_sdf(&t, &[], 0, 0, &mut s, &mut out);
        let at = |x: usize, y: usize| decode(out[y * 128 + x]);
        assert!(
            (at(50, 100) - 0.5).abs() < 0.2,
            "first solid row ≈ +0.5: {}",
            at(50, 100)
        );
        assert!(
            (at(50, 99) + 0.5).abs() < 0.2,
            "last air row ≈ -0.5: {}",
            at(50, 99)
        );
        assert!((at(50, 110) - 10.5).abs() < 0.3);
        assert!((at(50, 90) + 9.5).abs() < 0.3);
        assert!(at(50, 0) <= -RANGE_PX + 0.5, "far air clamps");
    }

    #[test]
    fn falling_debris_counts_as_solid_in_the_sdf() {
        // An all-air map with a 20×10 falling body at (40, 30) (#151).
        let t = Terrain::new(256, 256, &MaterialTable::standard());
        let pixels = vec![m::SOIL.0; 200];
        let d = DebrisView {
            x: 40,
            y: 30,
            w: 20,
            h: 10,
            pixels: &pixels,
        };
        assert_eq!(d.at(45, 35), m::SOIL.0);
        assert_eq!(d.at(39, 35), 0);
        assert!(d.overlaps(0, 0, 128, 128) && !d.overlaps(128, 0, 256, 128));
        let mut s = SdfScratch::default();
        let mut out = vec![0u8; (CHUNK * CHUNK) as usize];
        chunk_sdf(&t, &[d], 0, 0, &mut s, &mut out);
        let at = |x: usize, y: usize| decode(out[y * 128 + x]);
        assert!(at(50, 35) > 3.0, "inside the body: {}", at(50, 35));
        assert!(at(50, 20) < -5.0, "air above it: {}", at(50, 20));
        chunk_sdf(&t, &[], 0, 0, &mut s, &mut out);
        assert!(decode(out[35 * 128 + 50]) < 0.0, "without it: air");
    }

    #[test]
    fn halo_sees_neighbour_chunks() {
        // Solid only in chunk (1,0); chunk (0,0)'s right edge must still see it nearby.
        let mut t = Terrain::new(256, 128, &MaterialTable::standard());
        t.fill_with(|x, _| if x >= 128 { m::SOIL } else { m::AIR });
        let mut s = SdfScratch::default();
        let mut out = vec![0u8; (CHUNK * CHUNK) as usize];
        chunk_sdf(&t, &[], 0, 0, &mut s, &mut out);
        assert!((decode(out[64 * 128 + 127]) + 0.5).abs() < 0.2);
        let _ = IVec2::new(0, 0);
    }
}
