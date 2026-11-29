//! `tunnels` (§6.1): solid ground riddled with winding tunnels.
//!
//! The map below an open sky band is solid (soil over rock). `agentCount` diggers each
//! start somewhere inside and walk `walkLen` steps of half a brush. The heading turns a
//! little each step, biased back towards horizontal so tunnels have walkable floors. Each
//! step carves a disc of `brushRadius` (±15%). Agents bounce off the borders. Borders are
//! closed except the sky, so everything is anchored (§5.2).

use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::IVec2;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "tunnels";

/// The `tunnels` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tunnels;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "agentCount",
            description: "Number of diggers (more = more tunnels).",
            kind: ParamKind::Int {
                min: 1,
                max: 24,
                default: 7,
            },
        },
        ParamDef {
            key: "walkLen",
            description: "Steps each digger walks (longer = longer tunnels).",
            kind: ParamKind::Int {
                min: 40,
                max: 2000,
                default: 260,
            },
        },
        ParamDef {
            key: "brushRadius",
            description: "Tunnel radius, px (worms need at least 14 to stand up).",
            kind: ParamKind::Int {
                min: 14,
                max: 48,
                default: 18,
            },
        },
    ],
};

impl MapGenerator for Tunnels {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Tunnels"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let sky = hi / 5;
        let rock_from = hi - hi / 3;
        let mut t = Terrain::new(w, h, ctx.materials);
        let hf = Fx::from_int(hi);
        let water = ctx.params.water_level.clamp(Fx::ZERO, Fx::from_ratio(1, 5));
        t.water_level = hf - water * hf;
        t.border = BorderFlags::all();
        t.fill_with(|_, y| {
            if y < sky {
                m::AIR
            } else if y < rock_from {
                m::SOIL
            } else {
                m::ROCK
            }
        });
        let brush = ctx.custom.int("brushRadius") as i32;
        let steps = ctx.custom.int("walkLen");
        let margin = brush + 8;
        let (lo, hi_x) = (Fx::from_int(margin), Fx::from_int(wi - margin));
        let (top, bottom) = (Fx::from_int(sky + brush), Fx::from_int(hi - margin));
        for _ in 0..ctx.custom.int("agentCount") {
            let mut p = Vec2Fx::new(rng.fx_in(lo, hi_x), rng.fx_in(top, bottom));
            let mut heading = rng.fx_in(-Fx::PI, Fx::PI);
            let stride = Fx::from_int(brush) / 2;
            for _ in 0..steps {
                // Wander, pulled back towards horizontal (floors worms can walk on).
                heading += rng.fx_in(Fx::from_ratio(-3, 10), Fx::from_ratio(3, 10));
                let (s, c) = heading.sin_cos();
                heading -= s * Fx::from_ratio(1, 6);
                p += Vec2Fx::new(c, s) * stride;
                if p.x < lo || p.x > hi_x {
                    heading = Fx::PI - heading;
                    p.x = p.x.clamp(lo, hi_x);
                }
                if p.y < top || p.y > bottom {
                    heading = -heading;
                    p.y = p.y.clamp(top, bottom);
                }
                let r = (Fx::from_int(brush)
                    * rng.fx_in(Fx::from_ratio(85, 100), Fx::from_ratio(115, 100)))
                .floor_int() as u32;
                t.carve_circle(
                    IVec2::new(p.x.floor_int() as i32, p.y.floor_int() as i32),
                    r,
                );
            }
        }
        t
    }
}
