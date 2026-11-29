//! `ice_shelf` (§6.1): an arctic shelf over freezing sea.
//!
//! - **Shelf.** A wide fBm heightfield in the middle of the map, rock under a slippery
//!   **ice crust** (`materials::ICE`), dusted with a little snow on the flattest tops.
//!   Towards both ends it drops into the sea.
//! - **Crevasses.** `crevasseCount` narrow V-shaped cracks cut into the shelf. Each stops
//!   well above the sea bed, so the shelf stays one anchored piece.
//! - **Bergs.** `bergCount` icebergs stand in the open water either side. Each is a column
//!   of ice from the sea bed up through the waterline (only the tip shows above water), so
//!   it is anchored (§5.2).

use crate::noise::{fbm_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "ice_shelf";

/// The `ice_shelf` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct IceShelf;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "crevasseCount",
            description: "Cracks cut into the shelf.",
            kind: ParamKind::Int {
                min: 0,
                max: 12,
                default: 4,
            },
        },
        ParamDef {
            key: "bergCount",
            description: "Icebergs in the open water.",
            kind: ParamKind::Int {
                min: 0,
                max: 10,
                default: 4,
            },
        },
    ],
};

impl MapGenerator for IceShelf {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Ice shelf"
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
            .clamp(Fx::from_ratio(8, 100), Fx::from_ratio(30, 100));
        let water_y = (hf - water * hf).floor_int() as i32;
        let sea_bed = water_y + (hi - water_y) * 2 / 3;
        // The shelf spans the middle; its ends slope into the sea.
        let (s0, s1) = (
            wi * rng.int_in(14, 22) as i32 / 100,
            wi * rng.int_in(78, 86) as i32 / 100,
        );
        let ramp = wi / 14;
        let plateau = hi * rng.int_in(38, 50) as i32 / 100;
        let seed = rng.next_u64();
        let oct = Octaves {
            count: 5,
            gain: Fx::from_ratio(45, 100),
        };
        let mut top: Vec<i32> = (0..wi)
            .map(|x| {
                let n = fbm_1d(seed, Fx::from_ratio(x as i64, 260), oct);
                let shelf = plateau + (n * (hi / 7)).floor_int() as i32;
                // Smoothstep from the shelf down to the sea bed past each end.
                let out = if x < s0 {
                    s0 - x
                } else if x > s1 {
                    x - s1
                } else {
                    0
                };
                let k = (out.min(ramp) * 1024 / ramp) as i64;
                let k = k * k * (3 * 1024 - 2 * k) / (1024 * 1024); // 0..1024
                shelf + ((sea_bed - shelf) as i64 * k / 1024) as i32
            })
            .collect();
        // Crevasses: V-shaped cracks into the shelf, never down to the bed.
        let mut cracks: Vec<(i32, i32, i32)> = Vec::new(); // (x, half-width, bottom y)
        for _ in 0..ctx.custom.int("crevasseCount") {
            let x = rng.int_in(
                (s0 + ramp / 2) as i64,
                (s1 - ramp / 2).max(s0 + ramp / 2 + 1) as i64,
            ) as i32;
            let half = rng.int_in(14, 32) as i32;
            let depth = rng.int_in(60, 160) as i32;
            cracks.push((x, half, (top[x as usize] + depth).min(water_y - 8)));
        }
        // Bergs: ice columns standing on the sea bed, tips above the water.
        let mut bergs: Vec<(i32, i32, i32)> = Vec::new(); // (x0, x1, tip y)
        for i in 0..ctx.custom.int("bergCount") as i32 {
            let left = i % 2 == 0;
            let (lo, hi_x) = if left {
                (40, s0 - ramp - 60)
            } else {
                (s1 + ramp + 60, wi - 40)
            };
            if hi_x - lo < 80 {
                continue;
            }
            let bw = rng.int_in(50, 120) as i32;
            let x0 = rng.int_in(lo as i64, (hi_x - bw).max(lo + 1) as i64) as i32;
            let tip = water_y - rng.int_in(24, 70) as i32;
            bergs.push((x0, x0 + bw, tip));
        }
        for (x0, x1, tip) in &bergs {
            for x in *x0..*x1 {
                // Rounded top: lower towards the edges.
                let e = (x - x0).min(x1 - 1 - x);
                let y = tip + (16 - e.min(16)) * 2;
                let t = &mut top[x as usize];
                *t = (*t).min(y);
            }
        }
        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = Fx::from_int(water_y);
        t.border = BorderFlags::empty();
        t.fill_with(|x, y| {
            let ty = top[x as usize];
            if y < ty {
                return m::AIR;
            }
            for &(cx, half, bottom) in &cracks {
                // The crack narrows linearly from `half` at the surface to 0 at `bottom`.
                if y < bottom {
                    let surf = top[cx as usize];
                    let wd = half * (bottom - y) / (bottom - surf).max(1);
                    if (x - cx).abs() < wd {
                        return m::AIR;
                    }
                }
            }
            let in_berg = bergs.iter().any(|&(x0, x1, _)| x >= x0 && x < x1);
            if in_berg || y < ty + 14 && ty < water_y {
                m::ICE
            } else if y < ty + 60 && ty < water_y {
                m::SNOW
            } else {
                m::ROCK
            }
        });
        t
    }
}
