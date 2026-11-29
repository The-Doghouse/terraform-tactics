//! `floating_platforms` (§6.1): slabs floating over the sea.
//!
//! A `rows × cols` grid of cells across the upper map. Each cell holds one slab
//! (`slabSize` px wide at a 1024-px map height, scaled with it, ±25%), jittered within the cell: soil on rock with a gently noisy
//! top. Every slab has a small **bedrock core**, an indestructible anchor (§5.2), so
//! carving around it never drops it. The rest of the slab is ordinary destructible
//! terrain, and pieces cut off from the core fall as usual.

use crate::noise::{fbm_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "floating_platforms";

/// The `floating_platforms` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct FloatingPlatforms;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "rows",
            description: "Rows of slabs.",
            kind: ParamKind::Int {
                min: 1,
                max: 6,
                default: 3,
            },
        },
        ParamDef {
            key: "cols",
            description: "Slabs per row (capped so each cell is at least 160 px wide).",
            kind: ParamKind::Int {
                min: 2,
                max: 16,
                default: 6,
            },
        },
        ParamDef {
            key: "slabSize",
            description: "Typical slab width, px.",
            kind: ParamKind::Int {
                min: 64,
                max: 480,
                default: 200,
            },
        },
    ],
};

impl MapGenerator for FloatingPlatforms {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Floating platforms"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    /// Separate by design: crossing takes a rope, girder or teleport.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn min_solid_fraction(&self) -> Option<Fx> {
        Some(Fx::from_ratio(3, 100))
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let hf = Fx::from_int(hi);
        let water = ctx
            .params
            .water_level
            .clamp(Fx::from_ratio(5, 100), Fx::from_ratio(30, 100));
        let water_y = (hf - water * hf).floor_int() as i32;
        let rows = ctx.custom.int("rows") as i32;
        let cols = (ctx.custom.int("cols") as i32).min(wi / 160).max(2);
        // Sizes are authored for a 1024-px-tall map and scale with it.
        let scale = |v: i32| v * hi / 1024;
        let size = scale(ctx.custom.int("slabSize") as i32);
        let band_top = hi / 8;
        let band_bot = water_y - 60;
        let (cw, ch) = (wi / cols, ((band_bot - band_top) / rows.max(1)).max(80));
        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = Fx::from_int(water_y);
        t.border = BorderFlags::empty();
        t.fill_with(|_, _| m::AIR);
        let oct = Octaves {
            count: 3,
            gain: Fx::HALF,
        };
        for row in 0..rows {
            for col in 0..cols {
                let sw = (size * rng.int_in(75, 125) as i32 / 100)
                    .min(cw - 24)
                    .max(48);
                let sh = scale(rng.int_in(28, 56) as i32).max(24);
                let x0 = col * cw + rng.int_in(12, (cw - sw - 12).max(13) as i64) as i32;
                let y0 = band_top + row * ch + rng.int_in(24, (ch - sh).max(25) as i64) as i32;
                let seed = rng.next_u64();
                for x in x0..x0 + sw {
                    let u = Fx::from_ratio((x - x0) as i64, 40);
                    let bump = (fbm_1d(seed, u, oct) * 6).floor_int() as i32;
                    // Rounded underside: thinner towards the ends.
                    let e = (x - x0).min(x0 + sw - 1 - x);
                    let under = sh - (12 - e.min(12)) * sh / 24;
                    for y in (y0 + bump)..(y0 + under) {
                        let mat = if y < y0 + bump + 10 { m::SOIL } else { m::ROCK };
                        t.set(x, y, mat);
                    }
                }
                // The anchor: a bedrock core in the middle.
                let (cx, cy) = (x0 + sw / 2, y0 + sh / 2);
                for y in cy - 3..cy + 3 {
                    for x in cx - 5..cx + 5 {
                        t.set(x, y, m::BEDROCK);
                    }
                }
            }
        }
        t.finish_tick();
        t
    }
}
