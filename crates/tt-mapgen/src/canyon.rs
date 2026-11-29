//! `canyon` (§6.1): two tall masses either side of a deep chasm, crossed by bridges.
//!
//! The masses rise from the sea bed (anchored) with noisy tops and rough inner cliff faces.
//! The chasm (`gapWidth` px, ±10%) drops into the sea. `bridgeCount` girder bridges span
//! it at staggered heights, resting in both cliff faces, so they are anchored through the
//! masses.

use crate::noise::{fbm_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "canyon";

/// The `canyon` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Canyon;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "gapWidth",
            description: "Width of the chasm, px.",
            kind: ParamKind::Int {
                min: 120,
                max: 1200,
                default: 420,
            },
        },
        ParamDef {
            key: "bridgeCount",
            description: "Bridges across the chasm.",
            kind: ParamKind::Int {
                min: 0,
                max: 6,
                default: 2,
            },
        },
    ],
};

impl MapGenerator for Canyon {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Canyon"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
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
        let gap =
            (ctx.custom.int("gapWidth") as i32 * rng.int_in(90, 110) as i32 / 100).min(wi / 2);
        let centre = wi / 2 + rng.int_in(-(wi as i64) / 10, wi as i64 / 10) as i32;
        let (gl, gr) = (centre - gap / 2, centre + gap / 2);
        let top_seed = rng.next_u64();
        let face_seed = rng.next_u64();
        let oct = Octaves {
            count: 4,
            gain: Fx::HALF,
        };
        let plateau = hi * 3 / 10;
        let tops: Vec<i32> = (0..wi)
            .map(|x| {
                let n = fbm_1d(top_seed, Fx::from_ratio(x as i64, 220), oct);
                plateau + (n * (hi / 8)).floor_int() as i32
            })
            .collect();
        // Rough cliff faces: the gap edge wanders with depth (one offset per row).
        let wobble: Vec<i32> = (0..hi)
            .map(|y| (fbm_1d(face_seed, Fx::from_ratio(y as i64, 60), oct) * 24).floor_int() as i32)
            .collect();
        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = Fx::from_int(water_y);
        t.border = BorderFlags::empty();
        t.fill_with(|x, y| {
            let wob = wobble[y as usize];
            let in_gap = x > gl + wob && x < gr + wob;
            let shore = x < 16 || x >= wi - 16;
            if in_gap || shore && y < water_y || y < tops[x as usize] {
                m::AIR
            } else if y < tops[x as usize] + 40 {
                m::SOIL
            } else {
                m::ROCK
            }
        });
        let bridges = ctx.custom.int("bridgeCount") as i32;
        for b in 0..bridges {
            let y = plateau
                + 60
                + b * ((water_y - plateau - 120) / bridges.max(1))
                + rng.int_in(0, 30) as i32;
            for x in gl - 40..gr + 40 {
                for yy in y..y + 8 {
                    t.set(x, yy, m::GIRDER);
                }
            }
        }
        t.finish_tick();
        t
    }
}
