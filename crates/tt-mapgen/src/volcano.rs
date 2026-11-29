//! `volcano` (§6.1): a central cone over a ring of lava.
//!
//! - **Cone.** A steep cone (`coneHeight` of the map height) in the middle, with fBm
//!   roughness and a **crater** at the top holding a small lava pool.
//! - **Lowlands.** Rolling ground either side, with a rim at each map edge, so the lava
//!   cannot run off the map.
//! - **Lava lake.** Every low spot below the `lavaLevel` line (a share of the cone's
//!   height above the lowland floor) is filled with lava (`materials::LAVA`), which burns
//!   worms and flows (`tt_sim::liquid`).
//! - **Tubes.** `tubeCount` closed lava tubes wind down inside the cone, half full of lava.
//!   They never break the surface until something is carved into them.
//!
//! The cone and lowlands stand on the map's bottom row, so everything is anchored (§5.2).

use crate::noise::{fbm_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec;
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "volcano";

/// The `volcano` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Volcano;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "coneHeight",
            description: "Cone height as a share of the map height.",
            kind: ParamKind::Fx {
                min: Fx::from_raw(1_288_490_189),     // 0.30
                max: Fx::from_raw(3_435_973_837),     // 0.80
                default: Fx::from_raw(2_576_980_378), // 0.60
            },
        },
        ParamDef {
            key: "lavaLevel",
            description: "How high the lava lake fills the lowland basins (0 = none).",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::ONE,
                default: Fx::HALF,
            },
        },
        ParamDef {
            key: "tubeCount",
            description: "Lava tubes inside the cone.",
            kind: ParamKind::Int {
                min: 0,
                max: 6,
                default: 2,
            },
        },
    ],
};

impl MapGenerator for Volcano {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Volcano"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let hf = Fx::from_int(hi);
        let floor = hi * 78 / 100; // lowland base
        let cone_h = (ctx.custom.fx("coneHeight") * hf).floor_int() as i32;
        let peak = floor - cone_h;
        let cx = wi / 2 + rng.int_in(-(wi as i64) / 16, wi as i64 / 16) as i32;
        let base_half = (cone_h * 3 / 2).min(wi / 3);
        let crater_half = (base_half / 7).max(40);
        let crater_depth = (cone_h / 6).max(30);
        let seed = rng.next_u64();
        let low_seed = rng.next_u64();
        let oct = Octaves {
            count: 4,
            gain: Fx::HALF,
        };
        let rim = wi / 20;
        // Flank height at distance d from the axis: concave, (1 − d/base)^1.5.
        let flank = |d: i32| -> i32 {
            let u = ((base_half - d).max(0) as i64 * 1024 / base_half as i64) as i32; // 0..1024
            let shape = u as i64 * Fx::from_ratio(u as i64, 1024).sqrt().raw() / (1i64 << 32);
            floor - (cone_h as i64 * shape / 1024) as i32
        };
        // The summit is cut flat at the crater rim, and the bowl is sunk below that.
        let rim_y = flank(crater_half);
        let top: Vec<i32> = (0..wi)
            .map(|x| {
                // Lowlands: rolling hills, rising into a rim at each edge.
                let n = fbm_1d(low_seed, Fx::from_ratio(x as i64, 180), oct);
                let edge = x.min(wi - 1 - x);
                let lift = if edge < rim {
                    (rim - edge) * (hi / 5) / rim
                } else {
                    0
                };
                let low = floor + (n * (hi / 14)).floor_int() as i32 - lift;
                // Cone: concave flanks ((1-d)^1.5 ≈ (1-d)·√(1-d)), noisy.
                let d = (x - cx).abs();
                if d >= base_half {
                    return low;
                }
                let rough =
                    (fbm_1d(seed, Fx::from_ratio(x as i64, 70), oct) * 18).floor_int() as i32;
                let y = if d < crater_half {
                    // The crater: a round bowl, (1 − (d/r)²) deep.
                    let q = (d as i64 * 1024 / crater_half as i64).pow(2) / 1024;
                    rim_y + (crater_depth as i64 * (1024 - q) / 1024) as i32
                } else {
                    flank(d) + rough
                };
                y.min(low)
            })
            .collect();
        // Lava lake: fill basins below the line, from the lowest lowland point up.
        let lowest = top.iter().copied().max().unwrap_or(floor);
        let lava_frac = ctx.custom.fx("lavaLevel");
        let lake_y = lowest - (lava_frac * Fx::from_int(hi / 10)).floor_int() as i32;
        // Basins only: a column holds lava if ground rises above the line on both sides
        // (scan from each edge so lava never spills off the map).
        let mut walled = vec![false; wi as usize];
        let mut left_ok = false;
        for x in 0..wi as usize {
            left_ok |= top[x] < lake_y;
            walled[x] = left_ok;
        }
        let mut right_ok = false;
        for x in (0..wi as usize).rev() {
            right_ok |= top[x] < lake_y;
            walled[x] &= right_ok;
        }
        // Crater pool: the bottom half of the crater bowl.
        let crater_pool = rim_y + crater_depth / 2;
        let _ = peak;
        // Tubes: closed winding channels inside the cone.
        let mut tube = vec![0u8; (wi * hi) as usize]; // 0 rock, 1 air, 2 lava
        for _ in 0..ctx.custom.int("tubeCount") {
            let side = if rng.below(2) == 0 { -1 } else { 1 };
            let r = rng.int_in(9, 14) as i32;
            // From under the crater, down and out at a steeper slope than the flank.
            let mut x = cx + side * rng.int_in(0, crater_half as i64 / 2) as i32;
            let mut y = top[cx as usize] + r * 4;
            let steps = (base_half / 2) / 4;
            for _ in 0..steps {
                x += side * 4;
                y += rng.int_in(4, 9) as i32;
                if x < 0 || x >= wi || y + r * 3 >= floor {
                    break;
                }
                // Keep at least 3 radii of rock over the tube.
                if y - r < top[x as usize] + r * 3 {
                    break;
                }
                for dy in -r..=r {
                    for dx in -r..=r {
                        if dx * dx + dy * dy <= r * r {
                            let (px, py) = (x + dx, y + dy);
                            if px >= 0 && px < wi && py >= 0 && py < hi {
                                let i = (py * wi + px) as usize;
                                tube[i] = if dy > 0 { 2 } else { tube[i].max(1) };
                            }
                        }
                    }
                }
            }
        }
        let mut t = Terrain::new(w, h, ctx.materials);
        let water = ctx
            .params
            .water_level
            .clamp(Fx::ZERO, Fx::from_ratio(1, 20));
        t.water_level = hf - water * hf;
        t.border = BorderFlags::empty();
        t.fill_with(|x, y| {
            let xi = x as usize;
            let ty = top[xi];
            if y < ty {
                let crater = (x - cx).abs() < crater_half;
                if walled[xi] && y >= lake_y && !crater || crater && y >= crater_pool {
                    m::LAVA
                } else {
                    m::AIR
                }
            } else {
                match tube[(y * wi + x) as usize] {
                    1 => m::AIR,
                    2 => m::LAVA,
                    _ if y < ty + 8 && (x - cx).abs() >= base_half => m::SOIL,
                    _ => m::ROCK,
                }
            }
        });
        t
    }
}
