//! A tiny RGBA float canvas with antialiased signed-distance-field shapes.
//!
//! Colours are straight-alpha sRGB in `[0, 1]`. Every shape is an SDF (negative inside);
//! coverage is a 1-px ramp at the pixel centre, which is plenty for placeholder art.

/// RGBA colour, straight alpha, sRGB.
pub type Rgba = [f32; 4];

/// `0xRRGGBB` → opaque colour.
pub const fn hex(c: u32) -> Rgba {
    [
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
        1.0,
    ]
}

/// Linear interpolation of colours.
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Image buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    px: Vec<Rgba>,
    /// Pixels per drawing unit: shapes are given in units, so the same drawing renders
    /// larger and sharper at a higher scale (the intro's big mole, #422).
    scale: f32,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0.0; 4]; (w * h) as usize],
            scale: 1.0,
        }
    }

    /// A `w` × `h`-unit drawing at `scale` pixels per unit.
    pub fn scaled(w: u32, h: u32, scale: u32) -> Canvas {
        Canvas {
            scale: scale as f32,
            ..Canvas::new(w * scale, h * scale)
        }
    }

    /// Pixels per drawing unit.
    pub fn scale(&self) -> u32 {
        self.scale as u32
    }

    /// Box-filter down by a whole factor `k` (straight alpha, colour weighted by alpha):
    /// shrinks high-resolution art without aliasing. The scale divides too, to at least 1.
    pub fn downsample(&self, k: u32) -> Canvas {
        let k = k.max(1);
        let mut out = Canvas::new(self.w.div_ceil(k), self.h.div_ceil(k));
        out.scale = (self.scale / k as f32).max(1.0);
        for oy in 0..out.h {
            for ox in 0..out.w {
                let (mut sum, mut a, mut n) = ([0.0f32; 3], 0.0f32, 0.0f32);
                for y in oy * k..((oy + 1) * k).min(self.h) {
                    for x in ox * k..((ox + 1) * k).min(self.w) {
                        let p = self.get(x, y);
                        for i in 0..3 {
                            sum[i] += p[i] * p[3];
                        }
                        a += p[3];
                        n += 1.0;
                    }
                }
                let c = if a > 0.0 {
                    [sum[0] / a, sum[1] / a, sum[2] / a, a / n]
                } else {
                    [0.0; 4]
                };
                out.set(ox, oy, c);
            }
        }
        out
    }

    pub fn get(&self, x: u32, y: u32) -> Rgba {
        self.px[(y * self.w + x) as usize]
    }

    pub fn set(&mut self, x: u32, y: u32, c: Rgba) {
        self.px[(y * self.w + x) as usize] = c;
    }

    /// Source-over blend of `c` with extra coverage `cov`.
    fn over(&mut self, x: u32, y: u32, c: Rgba, cov: f32) {
        let a = c[3] * cov;
        if a <= 0.0 {
            return;
        }
        let d = self.get(x, y);
        let out_a = a + d[3] * (1.0 - a);
        let ch = |i: usize| (c[i] * a + d[i] * d[3] * (1.0 - a)) / out_a;
        self.set(x, y, [ch(0), ch(1), ch(2), out_a]);
    }

    /// Fill the shape `sdf(x, y) < 0` (pixel-centre coordinates, in units) with
    /// `paint(x, y)`.
    pub fn fill(&mut self, sdf: impl Fn(f32, f32) -> f32, paint: impl Fn(f32, f32) -> Rgba) {
        let k = self.scale;
        for y in 0..self.h {
            for x in 0..self.w {
                let (fx, fy) = ((x as f32 + 0.5) / k, (y as f32 + 0.5) / k);
                let cov = (0.5 - sdf(fx, fy) * k).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.over(x, y, paint(fx, fy), cov);
                }
            }
        }
    }

    /// Fill with an outline of `width` px drawn outside the shape.
    pub fn shape(
        &mut self,
        sdf: impl Fn(f32, f32) -> f32,
        outline: Rgba,
        width: f32,
        paint: impl Fn(f32, f32) -> Rgba,
    ) {
        self.fill(|x, y| sdf(x, y) - width, |_, _| outline);
        self.fill(sdf, paint);
    }

    /// Straight-alpha RGBA8 bytes.
    /// Pixel-art pass (#122): every `n`×`n` block becomes one colour (the mean of its
    /// opaque pixels) with hard alpha (opaque when at least half the block is). Size kept.
    pub fn pixelate(&mut self, n: u32) {
        for by in (0..self.h).step_by(n as usize) {
            for bx in (0..self.w).step_by(n as usize) {
                let (mut sum, mut opaque, mut total) = ([0.0f32; 3], 0u32, 0u32);
                for y in by..(by + n).min(self.h) {
                    for x in bx..(bx + n).min(self.w) {
                        let c = self.get(x, y);
                        total += 1;
                        if c[3] >= 0.5 {
                            opaque += 1;
                            for k in 0..3 {
                                sum[k] += c[k];
                            }
                        }
                    }
                }
                let out = if opaque * 2 >= total && opaque > 0 {
                    let k = opaque as f32;
                    [sum[0] / k, sum[1] / k, sum[2] / k, 1.0]
                } else {
                    [0.0, 0.0, 0.0, 0.0]
                };
                for y in by..(by + n).min(self.h) {
                    for x in bx..(bx + n).min(self.w) {
                        self.set(x, y, out);
                    }
                }
            }
        }
    }

    /// Outline the shape (#123): every mostly-transparent pixel touching a mostly-opaque one
    /// (8-neighbourhood) becomes `color`. Stays inside the canvas.
    pub fn outline(&mut self, color: Rgba) {
        let (w, h) = (self.w as i32, self.h as i32);
        let solid = |px: &[Rgba], x: i32, y: i32| {
            x >= 0 && y >= 0 && x < w && y < h && px[(y * w + x) as usize][3] >= 0.5
        };
        let before = self.px.clone();
        for y in 0..h {
            for x in 0..w {
                if solid(&before, x, y) {
                    continue;
                }
                let edge = (-1..=1).any(|dy| (-1..=1).any(|dx| solid(&before, x + dx, y + dy)));
                if edge {
                    self.px[(y * w + x) as usize] = color;
                }
            }
        }
    }

    /// Light the sprite as a rounded solid (#438): across a bevel `bevel` drawing units wide
    /// the surface normal turns from facing the viewer to the silhouette's edge normal, and
    /// it's lit from above and in front with a soft specular glint and a cool rim on the far
    /// side. Flat drawings gain volume without redrawing them; a fully lit face keeps its
    /// colour.
    pub fn relight(&mut self, bevel: f32, gloss: f32) {
        let (w, h) = (self.w as i32, self.h as i32);
        let idx = |x: i32, y: i32| (y * w + x) as usize;
        // Distance to the nearest mostly transparent pixel (or the canvas edge), two-pass
        // chamfer with 1 and √2 steps.
        let mut d: Vec<f32> = self
            .px
            .iter()
            .map(|p| if p[3] >= 0.5 { 1e6 } else { 0.0 })
            .collect();
        let diag = std::f32::consts::SQRT_2;
        for y in 0..h {
            for x in 0..w {
                let mut v = d[idx(x, y)];
                if v == 0.0 {
                    continue;
                }
                for (dx, dy, k) in [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, diag), (1, -1, diag)] {
                    let (nx, ny) = (x + dx, y + dy);
                    let n = if nx < 0 || ny < 0 || nx >= w {
                        0.0
                    } else {
                        d[idx(nx, ny)]
                    };
                    v = v.min(n + k);
                }
                d[idx(x, y)] = v;
            }
        }
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let mut v = d[idx(x, y)];
                if v == 0.0 {
                    continue;
                }
                for (dx, dy, k) in [(1, 0, 1.0), (0, 1, 1.0), (1, 1, diag), (-1, 1, diag)] {
                    let (nx, ny) = (x + dx, y + dy);
                    let n = if nx >= w || ny >= h || nx < 0 {
                        0.0
                    } else {
                        d[idx(nx, ny)]
                    };
                    v = v.min(n + k);
                }
                d[idx(x, y)] = v;
            }
        }
        let at = |x: i32, y: i32| d[idx(x.clamp(0, w - 1), y.clamp(0, h - 1))];
        let r = (bevel * self.scale).max(1.0);
        let l = {
            let v = [-0.3f32, -0.75, 0.6];
            let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / n, v[1] / n, v[2] / n]
        };
        let (amb, kd) = (0.45f32, 0.8f32);
        let flat = amb + kd * l[2];
        let half = {
            let v = [l[0], l[1], l[2] + 1.0];
            let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / n, v[1] / n, v[2] / n]
        };
        for y in 0..h {
            for x in 0..w {
                let i = idx(x, y);
                let p = self.px[i];
                if p[3] <= 0.0 {
                    continue;
                }
                // Outward edge normal: down the distance gradient.
                let g = [at(x - 1, y) - at(x + 1, y), at(x, y - 1) - at(x, y + 1)];
                let gl = (g[0] * g[0] + g[1] * g[1]).sqrt();
                let n2 = if gl > 1e-4 {
                    [g[0] / gl, g[1] / gl]
                } else {
                    [0.0, 0.0]
                };
                let u = 1.0 - (d[i] / r).clamp(0.0, 1.0);
                let nz = (1.0 - u * u).max(0.0).sqrt() + 0.15;
                let nl = (n2[0] * u * n2[0] * u + n2[1] * u * n2[1] * u + nz * nz).sqrt();
                let n = [n2[0] * u / nl, n2[1] * u / nl, nz / nl];
                let dot = n[0] * l[0] + n[1] * l[1] + n[2] * l[2];
                let lit = (amb + kd * dot.max(0.0)) / flat;
                let nh = (n[0] * half[0] + n[1] * half[1] + n[2] * half[2]).max(0.0);
                let spec = gloss * nh.powf(28.0);
                // A cool rim of sky light on the edges turned away from the sun.
                let rim = 0.18 * u.powi(3) * (n2[0] * 0.5 + n2[1] * 0.85).max(0.0);
                let c = [
                    p[0] * lit + spec + rim * 0.75,
                    p[1] * lit + spec + rim * 0.85,
                    p[2] * lit + spec + rim,
                    p[3],
                ];
                self.px[i] = c.map(|v| v.clamp(0.0, 1.0));
            }
        }
    }

    /// Apply `f` to every pixel (straight-alpha sRGB).
    pub fn map_px(&mut self, f: impl Fn(Rgba) -> Rgba) {
        for p in &mut self.px {
            *p = f(*p);
        }
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        self.px
            .iter()
            .flat_map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect()
    }
}

// --- SDF primitives (negative inside) ---

pub fn circle(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
}

/// Rounded rectangle centred on `(cx, cy)` with half-extents `(hw, hh)` and corner radius `r`.
pub fn rbox(cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let qx = (x - cx).abs() - hw + r;
        let qy = (y - cy).abs() - hh + r;
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
    }
}

/// Segment `a → b` with radius `r`.
pub fn capsule(ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let (px, py, dx, dy) = (x - ax, y - ay, bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
        ((px - dx * t).powi(2) + (py - dy * t).powi(2)).sqrt() - r
    }
}

/// Rotate a shape by `angle` radians about `(cx, cy)`.
pub fn rotate(
    f: impl Fn(f32, f32) -> f32,
    cx: f32,
    cy: f32,
    angle: f32,
) -> impl Fn(f32, f32) -> f32 {
    let (s, c) = angle.sin_cos();
    move |x, y| {
        let (dx, dy) = (x - cx, y - cy);
        f(cx + dx * c + dy * s, cy - dx * s + dy * c)
    }
}

// --- Deterministic noise (integer hash; floats are fine outside the sim) ---

pub fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(0x8da6_b343)
        .wrapping_add((y as u32).wrapping_mul(0xd816_3841))
        .wrapping_add(seed.wrapping_mul(0xcb1a_b31f));
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Value noise that tiles with period `p` lattice cells.
pub fn tile_noise(x: f32, y: f32, p: i32, seed: u32) -> f32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - ix as f32, y - iy as f32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let h = |i: i32, j: i32| hash(i.rem_euclid(p), j.rem_euclid(p), seed);
    let a = h(ix, iy) + (h(ix + 1, iy) - h(ix, iy)) * s(fx);
    let b = h(ix, iy + 1) + (h(ix + 1, iy + 1) - h(ix, iy + 1)) * s(fx);
    a + (b - a) * s(fy)
}

/// Tileable fBm over a `size`-px image: `u, v` in pixels, `cells` lattice cells across.
pub fn tile_fbm(u: f32, v: f32, size: f32, cells: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm, mut p) = (0.0, 1.0, 0.0, cells);
    for o in 0..octaves {
        let k = p as f32 / size;
        sum += tile_noise(u * k, v * k, p, seed.wrapping_add(o)) * amp;
        norm += amp;
        amp *= 0.5;
        p *= 2;
    }
    sum / norm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_fbm_wraps() {
        for v in [0.0, 17.0, 63.5] {
            let a = tile_fbm(0.0, v, 128.0, 4, 4, 9);
            let b = tile_fbm(128.0, v, 128.0, 4, 4, 9);
            assert!((a - b).abs() < 1e-5, "{a} vs {b}");
        }
    }

    #[test]
    fn circle_coverage_is_antialiased() {
        let mut c = Canvas::new(8, 8);
        c.fill(circle(4.0, 4.0, 3.0), |_, _| hex(0xffffff));
        assert_eq!(c.get(4, 4)[3], 1.0);
        assert_eq!(c.get(0, 0)[3], 0.0);
        let edge = c.get(1, 4)[3];
        assert!(edge > 0.0 && edge < 1.0, "{edge}");
    }
}
