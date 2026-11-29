//! `classic_hills` (§6.1): an island of rolling hills over the sea.
//!
//! 1. **Profile.** `peakCount` peaks are placed one per equal-width segment (jittered), with
//!    a valley between neighbours and low shoulders at both edges. Control points are joined
//!    with the quintic fade, so the large-scale shape has exactly `peakCount` major peaks.
//! 2. **Detail.** Ridged fBm (4 octaves, 192 → 24 px wavelengths) adds crags; `roughness`
//!    scales its amplitude and persistence. `0` gives smooth dunes, `1` jagged ridgelines.
//! 3. **Shore.** The outer 1/16 of the width tapers below the waterline, so the island ends
//!    in the sea rather than a vertical wall.
//! 4. **Materials.** Soil from the surface down, rock below a noisy depth. With
//!    `MapParams::cavern`, a noisy rock roof is added and every border is closed.

use crate::noise::{fade, fbm_1d, ridged_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "classic_hills";

/// The `classic_hills` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClassicHills;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "roughness",
            description: "Crag amplitude, 0 = smooth dunes, 1 = jagged ridges.",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::ONE,
                default: Fx::HALF,
            },
        },
        ParamDef {
            key: "peakCount",
            description: "Number of major peaks (at most one per 128 px of width).",
            kind: ParamKind::Int {
                min: 1,
                max: 12,
                default: 4,
            },
        },
    ],
};

/// Narrowest segment per peak, in pixels; `peakCount` is capped to `width / this`.
const MIN_PEAK_SPACING: i64 = 128;

/// Coarsest crag wavelength in pixels.
const DETAIL_WAVELENGTH: i64 = 192;

/// `n / d` as `Fx` (small integer ratios only).
fn r(n: i64, d: i64) -> Fx {
    Fx::from_ratio(n, d)
}

/// Large-scale height profile in `[0, 1]`, one value per column.
fn profile(w: i64, peaks: i64, rng: &mut Pcg64) -> Vec<Fx> {
    let seg = Fx::from_i64(w) / Fx::from_i64(peaks);
    // Control points (x in px, height in [0, 1]), x strictly increasing.
    let mut pts: Vec<(Fx, Fx)> = Vec::with_capacity(2 * peaks as usize + 1);
    pts.push((Fx::ZERO, rng.fx_in(r(1, 10), r(3, 10))));
    for i in 0..peaks {
        let centre = seg * Fx::from_i64(i) + seg / 2;
        let x = centre + rng.fx_in(-seg / 5, seg / 5);
        pts.push((x, rng.fx_in(r(65, 100), Fx::ONE)));
        if i + 1 < peaks {
            let valley = centre + seg + rng.fx_in(-seg / 6, seg / 6) - seg / 2;
            pts.push((valley, rng.fx_in(r(15, 100), r(45, 100))));
        }
    }
    pts.push((Fx::from_i64(w), rng.fx_in(r(1, 10), r(3, 10))));

    let mut out = Vec::with_capacity(w as usize);
    let mut k = 0;
    for x in 0..w {
        let xf = Fx::from_i64(x);
        while k + 2 < pts.len() && pts[k + 1].0 <= xf {
            k += 1;
        }
        let ((x0, v0), (x1, v1)) = (pts[k], pts[k + 1]);
        let t = ((xf - x0) / (x1 - x0)).clamp(Fx::ZERO, Fx::ONE);
        out.push(v0.lerp(v1, fade(t)));
    }
    out
}

impl MapGenerator for ClassicHills {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Classic hills"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i64, h as i64);
        let hf = Fx::from_i64(hi);
        let roughness = ctx.custom.fx("roughness");
        // At most one peak per MIN_PEAK_SPACING px, or slopes get too steep to stand on.
        let peaks = ctx
            .custom
            .int("peakCount")
            .clamp(1, (wi / MIN_PEAK_SPACING).max(1));
        let water = ctx.params.water_level.clamp(Fx::ZERO, Fx::ONE);

        // Vertical band of the profile, as fractions of the height measured from the bottom.
        let lo = (water + r(5, 100)).max(r(12, 100)).min(r(75, 100));
        let top = (lo + r(20, 100)).max(r(85, 100)).min(r(95, 100));
        let shore_floor = water - r(8, 100);

        let base = profile(wi, peaks, rng);
        let detail_seed = rng.next_u64();
        let rock_seed = rng.next_u64();
        let roof_seed = rng.next_u64();

        // Crags have a fixed size in pixels (coarsest wavelength 192 px, finest 24 px), so
        // more peaks or a wider map never turns them into pixel noise.
        let detail = Octaves {
            count: 4,
            gain: r(40, 100) + roughness / 5,
        };
        let detail_amp = roughness * r(18, 100);
        let shore = (wi / 16).max(1);
        let rock_oct = Octaves {
            count: 3,
            gain: Fx::HALF,
        };

        let mut surface = Vec::with_capacity(w as usize);
        let mut rock = Vec::with_capacity(w as usize);
        let mut roof = Vec::with_capacity(w as usize);
        for x in 0..wi {
            let u = r(x, wi);
            let crag = ridged_1d(detail_seed, r(x, DETAIL_WAVELENGTH), detail);
            let mut v = base[x as usize] + crag * detail_amp;
            v = v.clamp(Fx::ZERO, Fx::ONE);
            let mut frac = lo + (top - lo) * v;
            let edge = x.min(wi - 1 - x);
            if edge < shore {
                frac = shore_floor.lerp(frac, fade(r(edge, shore)));
            }
            let sy = (hf - frac * hf).floor_int().clamp(0, hi);
            surface.push(sy as i32);

            let depth = hf * (r(24, 100) + fbm_1d(rock_seed, u * 8, rock_oct) / 10);
            rock.push((Fx::from_i64(sy) + depth).floor_int().clamp(0, hi) as i32);

            if ctx.params.cavern {
                let n = fbm_1d(roof_seed, u * 6, rock_oct); // [-1, 1]
                let thick = hf * (r(8, 100) + (n + Fx::ONE) * r(5, 100));
                // Keep at least a quarter of the height open above the ground.
                let max_roof = (sy - hi / 4).max(0);
                roof.push(thick.floor_int().clamp(0, max_roof) as i32);
            } else {
                roof.push(0);
            }
        }

        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = hf - water * hf;
        t.border = if ctx.params.cavern {
            BorderFlags::all()
        } else {
            BorderFlags::empty()
        };
        t.fill_with(|x, y| {
            let x = x as usize;
            if y < roof[x] || y >= rock[x] {
                m::ROCK
            } else if y >= surface[x] {
                m::SOIL
            } else {
                m::AIR
            }
        });
        t
    }
}
