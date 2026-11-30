//! `multi_island` (§6.1): an archipelago. Several islands rise out of the sea, separated by
//! open water.
//!
//! 1. **Seeds.** `islandCount` centres are spread across the width (one per equal slot),
//!    each jittered within its slot (1-D Poisson-disk-like: neighbours keep at least
//!    `separation` of a slot apart).
//! 2. **Shapes.** Each island is a smooth flat-topped bump, `(1 − d⁸)²`, running from
//!    the sea bed up to a random peak. Its left and right half-widths differ (asymmetry),
//!    and both shrink randomly with `sizeVariance`.
//! 3. **Erosion.** Ridged fBm carves the crests, and fBm roughens the flanks, so no two
//!    islands share a silhouette.
//! 4. Every island stands on the sea bed (a heightfield down to the bottom row), so it is
//!    anchored (§5.2): carving under it never drops it.

use crate::noise::{fbm_1d, ridged_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "multi_island";

/// The `multi_island` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct MultiIsland;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "islandCount",
            description: "Number of islands (at most one per 240 px of width).",
            kind: ParamKind::Int {
                min: 2,
                max: 10,
                default: 4,
            },
        },
        ParamDef {
            key: "separation",
            description: "Open water between islands, as a share of each island's slot.",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::from_raw(3 << 30),         // 0.75
                default: Fx::from_raw(644_245_094), // 0.15
            },
        },
        ParamDef {
            key: "sizeVariance",
            description: "How much island sizes differ (0 = all the same).",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::ONE,
                default: Fx::from_raw(1_717_986_918), // 0.4
            },
        },
    ],
};

fn r(n: i64, d: i64) -> Fx {
    Fx::from_ratio(n, d)
}

impl MapGenerator for MultiIsland {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Multi-island"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    /// Separate by design: crossing takes a rope, girder or teleport.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i64, h as i64);
        let hf = Fx::from_i64(hi);
        let water = ctx.params.water_level.clamp(r(2, 100), r(40, 100));
        let water_y = hf - water * hf;
        let n = ctx.custom.int("islandCount").clamp(2, (wi / 240).max(2));
        let sep = ctx.custom.fx("separation");
        let var = ctx.custom.fx("sizeVariance");

        let slot = Fx::from_i64(wi) / Fx::from_i64(n);
        // (centre, left half-width, right half-width, peak)
        let mut islands: Vec<(Fx, Fx, Fx, Fx)> = Vec::with_capacity(n as usize);
        for i in 0..n {
            let room = slot * (Fx::ONE - sep);
            let half = room / 2 * (Fx::ONE - var * rng.fx_in(Fx::ZERO, r(6, 10)));
            let (left, right) = (
                half * rng.fx_in(r(75, 100), r(125, 100)),
                half * rng.fx_in(r(75, 100), r(125, 100)),
            );
            let slack = (slot - left - right).max(Fx::ZERO) / 2;
            let centre = slot * Fx::from_i64(i) + slot / 2 + rng.fx_in(-slack, slack) / 2;
            let peak = hf * rng.fx_in(r(25, 100), r(55, 100));
            islands.push((centre, left, right, peak));
        }
        let flank_seed = rng.next_u64();
        let crest_seed = rng.next_u64();
        let rock_seed = rng.next_u64();
        let crest = Octaves {
            count: 4,
            gain: r(45, 100),
        };
        let sea_bed = water_y + (hf - water_y) / 2;

        let mut surface = Vec::with_capacity(w as usize);
        let mut rock = Vec::with_capacity(w as usize);
        for x in 0..wi {
            let xf = Fx::from_i64(x);
            let mut top = sea_bed;
            for &(c, left, right, peak) in &islands {
                let d = if xf < c {
                    (c - xf) / left
                } else {
                    (xf - c) / right
                };
                if d < Fx::ONE {
                    // `(1 − d⁸)²`: a broad, flat-topped island (room to stand, #193) with
                    // steeper shoulders, rather than a cone that only has room at its tip.
                    let d2 = d * d;
                    let b = Fx::ONE - d2 * d2 * d2 * d2;
                    let bump = b * b;
                    // From the sea bed (bump 0) up to the peak (bump 1): no step at the foot.
                    let rise = (sea_bed - water_y + peak) * bump;
                    let crag = ridged_1d(crest_seed, r(x, 220), crest) * r(4, 100) * hf * bump;
                    let flank =
                        fbm_1d(flank_seed, r(x, 90), crest) * r(5, 100) * hf * b * (Fx::ONE - b);
                    let y = sea_bed - rise + crag / 2 + flank;
                    top = top.min(y);
                }
            }
            let sy = top.floor_int().clamp(0, hi) as i32;
            surface.push(sy);
            let n = ridged_1d(rock_seed, r(x, 300), crest);
            rock.push(
                (Fx::from_int(sy) + hf * (r(12, 100) + n / 20))
                    .floor_int()
                    .clamp(0, hi) as i32,
            );
        }

        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = water_y;
        t.border = BorderFlags::empty();
        t.fill_with(|x, y| {
            let x = x as usize;
            if y >= rock[x] {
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
