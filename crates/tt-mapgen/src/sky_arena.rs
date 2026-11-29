//! `sky_arena` (§6.1): a few thin, wide platforms high in the sky, and nothing below but
//! the sea. A mistimed step is a long fall.
//!
//! `platformCount` platforms (180–420 px wide, 14–22 px thick, soil on rock) are placed
//! without overlapping, in the upper 60% of the map. Each has a **bedrock core** anchor
//! (§5.2).

use crate::noise::{fbm_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "sky_arena";

/// The `sky_arena` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkyArena;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[ParamDef {
        key: "platformCount",
        description: "Number of platforms.",
        kind: ParamKind::Int {
            min: 3,
            max: 20,
            default: 8,
        },
    }],
};

impl MapGenerator for SkyArena {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Sky arena"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    /// Separate by design: crossing takes a rope, girder or teleport.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn min_solid_fraction(&self) -> Option<Fx> {
        Some(Fx::from_ratio(1, 200))
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let hf = Fx::from_int(hi);
        let water = ctx
            .params
            .water_level
            .clamp(Fx::from_ratio(5, 100), Fx::from_ratio(20, 100));
        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = hf - water * hf;
        t.border = BorderFlags::empty();
        t.fill_with(|_, _| m::AIR);
        let n = ctx.custom.int("platformCount") as usize;
        // Rectangles (x0, y0, x1, y1) with 40-px clearance around each.
        let mut placed: Vec<(i32, i32, i32, i32)> = Vec::new();
        let oct = Octaves {
            count: 2,
            gain: Fx::HALF,
        };
        for _ in 0..n * 30 {
            if placed.len() >= n {
                break;
            }
            // Authored for a 1024-px-tall map; scales with it.
            let pw = rng.int_in(180, 420) as i32 * hi / 1024;
            let ph = rng.int_in(14, 22) as i32;
            let x0 = rng.int_in(24, (wi - pw - 24).max(25) as i64) as i32;
            let y0 = rng.int_in((hi / 10) as i64, (hi * 6 / 10) as i64) as i32;
            let r = (x0, y0, x0 + pw, y0 + ph);
            let clear = placed
                .iter()
                .all(|q| r.2 + 40 < q.0 || q.2 + 40 < r.0 || r.3 + 48 < q.1 || q.3 + 48 < r.1);
            if !clear {
                continue;
            }
            placed.push(r);
            let seed = rng.next_u64();
            for x in r.0..r.2 {
                let bump = (fbm_1d(seed, Fx::from_ratio((x - r.0) as i64, 50), oct) * 4).floor_int()
                    as i32;
                for y in (r.1 + bump)..r.3 {
                    t.set(x, y, if y < r.1 + bump + 6 { m::SOIL } else { m::ROCK });
                }
            }
            let (cx, cy) = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            for y in cy - 2..cy + 3 {
                for x in cx - 5..cx + 5 {
                    t.set(x, y, m::BEDROCK);
                }
            }
        }
        t.finish_tick();
        t
    }
}
