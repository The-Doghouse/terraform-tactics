//! `forts` (#530): two fortresses facing each other across the sea, the genre's
//! best-loved artillery mode.
//!
//! Each side is a headland rising from the sea bed, its inner end a cliff above the strait,
//! its outer end a beach. On each stands a fort, mirrored, built of the theme's stone
//! ([`wall_material`]: brick, ice, concrete) on ground levelled for it:
//!
//! - a **keep**: walls [`WALL`] px thick round [`floors`] storeys of rooms [`ROOM_H`] px
//!   tall, floored with wood (ice in the arctic, girders in the city and on alien worlds),
//!   each floor with a hatch a mole can jump up through, alternating sides, so every room is
//!   reachable from the ground;
//! - two **towers**, one at each end, rising two storeys above the keep's roof;
//! - **battlements** (crenellations) on every roof, **arrow slits** in the wall that faces
//!   the enemy, a **door** at the foot of each end, and on the tower facing the strait a
//!   girder **balcony** on diagonal braces.
//!
//! Spawn points fall where moles can stand (floors, roofs, the ground). The sides are
//! separated by design ([`MapGenerator::min_reachable_fraction`] is 0), and the sim gives
//! each team its own fort ([`MapGenerator::sides`]). Integer arithmetic only.

use crate::noise::{fbm_1d, Octaves};
use crate::params::ParamSchema;
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId, Room, Structure, StructureKind};
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "forts";

/// Wall thickness, px.
pub const WALL: i32 = 10;
/// A room's clear height, px (a mole stands about 24 px tall and jumps ~70).
pub const ROOM_H: i32 = 36;
/// Floor slab thickness, px.
pub const SLAB: i32 = 8;
/// A floor hatch's width, px.
pub const HATCH: i32 = 30;
/// A tower's width, px.
pub const TOWER: i32 = 84;

/// The `forts` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Forts;

static SCHEMA: ParamSchema = ParamSchema { params: &[] };

/// What a fort's walls are built of, by theme.
pub fn wall_material(theme: &str) -> MaterialId {
    match theme {
        "arctic" => m::ICE,
        "urban" | "alien" => m::CONCRETE,
        _ => m::BRICK,
    }
}

/// What its floors are made of, by theme.
pub fn floor_material(theme: &str) -> MaterialId {
    match theme {
        "arctic" => m::ICE,
        "urban" | "alien" => m::GIRDER,
        _ => m::WOOD,
    }
}

/// Storeys in the keep for a map `h` px tall.
pub fn floors(h: i32) -> i32 {
    (h / 220).clamp(3, 7)
}

impl MapGenerator for Forts {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Forts"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn reads_theme(&self) -> bool {
        true
    }

    fn sides(&self) -> u8 {
        2
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        self.generate_built(ctx, rng).0
    }

    fn generate_built(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> (Terrain, Vec<Structure>) {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let hf = Fx::from_int(hi);
        let water = ctx
            .params
            .water_level
            .clamp(Fx::from_ratio(5, 100), Fx::from_ratio(25, 100));
        let water_y = (hf - water * hf).floor_int() as i32;
        let theme = ctx.params.theme.0.as_str();
        let mut t = Terrain::new(w, h, ctx.materials);
        t.water_level = Fx::from_int(water_y);
        t.border = BorderFlags::empty();

        // The strait between the headlands: a fifth to a quarter of the width.
        let gap = wi * rng.int_in(20, 26) as i32 / 100;
        let centre = wi / 2 + rng.int_in(-(wi as i64) / 40, wi as i64 / 40) as i32;
        let (inner_l, inner_r) = (centre - gap / 2, centre + gap / 2);
        let ground = hi * rng.int_in(58, 64) as i32 / 100;
        let seed = rng.next_u64();
        let oct = Octaves {
            count: 4,
            gain: Fx::HALF,
        };
        let beach = wi / 14;
        let tops: Vec<i32> = (0..wi)
            .map(|x| {
                let n = fbm_1d(seed, Fx::from_ratio(x as i64, 260), oct);
                let mut y = ground + (n * (hi / 14)).floor_int() as i32;
                // The outer ends slope down into the sea (a beach to be knocked off).
                let edge = x.min(wi - 1 - x);
                if edge < beach {
                    y += (water_y + 24 - y) * (beach - edge) / beach;
                }
                y
            })
            .collect();
        // Rough cliff faces over the strait: the inner edge wanders with depth.
        let face_seed = rng.next_u64();
        let wobble: Vec<i32> = (0..hi)
            .map(|y| (fbm_1d(face_seed, Fx::from_ratio(y as i64, 50), oct) * 18).floor_int() as i32)
            .collect();
        t.fill_with(|x, y| {
            let wob = wobble[y as usize];
            let in_gap = x > inner_l + wob && x < inner_r - wob;
            if in_gap || y < tops[x as usize] {
                m::AIR
            } else if y < tops[x as usize] + 36 {
                m::SOIL
            } else {
                m::ROCK
            }
        });

        let wall = wall_material(theme);
        let floor = floor_material(theme);
        let storeys = floors(hi);
        let mut built = Vec::new();
        // Each fort stands on the middle of its headland, the keep's width set by the room.
        for side in [-1i32, 1] {
            let (land0, land1) = if side < 0 {
                (beach, inner_l - 40)
            } else {
                (inner_r + 40, wi - beach)
            };
            let span = land1 - land0;
            let width = (span * rng.int_in(40, 52) as i32 / 100).max(TOWER * 2 + 160);
            let x0 = land0 + (span - width) / 2 + rng.int_in(-20, 20) as i32;
            let x1 = x0 + width;
            built.push(build_fort(&mut t, x0, x1, side, storeys, wall, floor, rng));
        }
        t.finish_tick();
        (t, built)
    }
}

fn set_solid(t: &mut Terrain, x: i32, y: i32, mat: MaterialId) {
    if x >= 0 && y >= 0 && x < t.width() as i32 && y < t.height() as i32 {
        t.set(x, y, mat);
    }
}

fn fill(t: &mut Terrain, x0: i32, x1: i32, y0: i32, y1: i32, mat: MaterialId) {
    for y in y0..y1 {
        for x in x0..x1 {
            set_solid(t, x, y, mat);
        }
    }
}

/// Build one fort over `x0..x1`. `side` is −1 for the left fort (the strait to its right),
/// +1 for the right one; its enemy-facing end is the one toward the strait.
#[allow(clippy::too_many_arguments)]
fn build_fort(
    t: &mut Terrain,
    x0: i32,
    x1: i32,
    side: i32,
    storeys: i32,
    wall: MaterialId,
    floor: MaterialId,
    rng: &mut Pcg64,
) -> Structure {
    // Level the ground under it: fill up to the lowest top under the footprint's highest
    // point, so the fort stands on a plinth of earth rather than stilts.
    let top = |t: &Terrain, x: i32| {
        (0..t.height() as i32)
            .find(|&y| t.is_solid(x, y))
            .unwrap_or(t.height() as i32)
    };
    let base = (x0 - 16..x1 + 16).map(|x| top(t, x)).min().unwrap_or(0);
    for x in x0 - 16..x1 + 16 {
        let tx = top(t, x);
        if tx > base {
            fill(t, x, x + 1, base, tx, m::SOIL);
        }
    }
    // A sloped skirt either side, so the plinth meets the land.
    for d in 0..40 {
        for x in [x0 - 16 - d, x1 + 16 + d] {
            let tx = top(t, x);
            let want = base + d * 3 / 4;
            if tx > want {
                fill(t, x, x + 1, want, tx, m::SOIL);
            }
        }
    }
    let storey = ROOM_H + SLAB;
    let keep_h = storeys * storey + SLAB;
    let tower_h = keep_h + 2 * storey;
    let roof = base - keep_h; // the keep's roof slab's top
    let ttop = base - tower_h; // the towers' roof slab's top
                               // The inner (enemy-facing) end.
    let inner_x = if side < 0 { x1 } else { x0 };
    let towers = [(x0, x0 + TOWER), (x1 - TOWER, x1)];

    // Shells: the keep between the towers, the towers to their height.
    fill(t, x0, x1, roof, base, wall);
    for &(a, b) in &towers {
        fill(t, a, b, ttop, base, wall);
    }
    // Rooms: hollow out each storey, leaving walls and slabs.
    let room = |t: &mut Terrain, a: i32, b: i32, y_floor: i32| {
        fill(t, a + WALL, b - WALL, y_floor - ROOM_H, y_floor, m::AIR);
    };
    for k in 0..storeys {
        let yf = base - k * storey;
        // The keep's halls run tower to tower, walls between.
        room(t, x0 + TOWER - WALL, x1 - TOWER + WALL, yf);
        for &(a, b) in &towers {
            room(t, a, b, yf);
        }
        // Inner doorways from each tower into the hall (full room height less a lintel).
        let door_y = yf - 26;
        fill(t, x0 + TOWER - WALL, x0 + TOWER, door_y, yf, m::AIR);
        fill(t, x1 - TOWER, x1 - TOWER + WALL, door_y, yf, m::AIR);
        // Floor slabs are the fort's floor material (the ground storey stands on earth).
        if k > 0 {
            fill(t, x0 + WALL, x1 - WALL, yf, yf + SLAB, floor);
        }
    }
    // The towers' upper storeys.
    for k in storeys..storeys + 2 {
        let yf = base - k * storey - SLAB;
        for &(a, b) in &towers {
            fill(t, a + WALL, b - WALL, yf, yf + SLAB, floor);
            room(t, a, b, yf);
        }
    }
    // Hatches through every slab, alternating ends of the hall, and in every tower slab.
    for k in 1..storeys {
        let yf = base - k * storey;
        let hx = if k % 2 == 1 {
            x0 + TOWER + 24
        } else {
            x1 - TOWER - 24 - HATCH
        };
        fill(t, hx, hx + HATCH, yf - 2, yf + SLAB, m::AIR);
    }
    for k in 1..storeys + 2 {
        // The towers' slabs: the keep's floors, then (from the keep's roof up) their own.
        let yf = if k < storeys {
            base - k * storey
        } else {
            base - k * storey - SLAB
        };
        for &(a, b) in &towers {
            // Against alternate walls, so the floor beside it is wide enough to stand on.
            let mid = if k % 2 == 1 {
                a + WALL
            } else {
                b - WALL - HATCH
            };
            fill(t, mid, mid + HATCH, yf - 2, yf + SLAB, m::AIR);
        }
    }
    // The keep's roof: a hatch up onto it, beside the inner tower.
    let rx = if side < 0 {
        x1 - TOWER - 24 - HATCH
    } else {
        x0 + TOWER + 24
    };
    fill(t, rx, rx + HATCH, roof, roof + SLAB + 2, m::AIR);
    for &(a, b) in &towers {
        let mid = (a + b) / 2 - HATCH / 2;
        fill(t, mid, mid + HATCH, ttop, ttop + SLAB + 2, m::AIR);
    }
    // Battlements: merlons 10 px wide, 10 tall, every 20 along each roof's edge.
    let merlons = |t: &mut Terrain, a: i32, b: i32, y: i32| {
        let mut x = a;
        while x + 10 <= b {
            fill(t, x, x + 10, y - 10, y, wall);
            x += 20;
        }
    };
    merlons(t, x0 + TOWER, x1 - TOWER, roof);
    for &(a, b) in &towers {
        merlons(t, a, b, ttop);
    }
    // Doors at the foot of each end, out onto the ground.
    for x in [x0, x1 - WALL] {
        fill(t, x, x + WALL, base - 26, base, m::AIR);
    }
    // Arrow slits in the enemy-facing tower, one per storey above the ground.
    let slit_x = if side < 0 { x1 - WALL } else { x0 };
    for k in 1..storeys + 2 {
        let yf = base - k * storey;
        fill(t, slit_x, slit_x + WALL, yf - 22, yf - 8, m::AIR);
    }
    // A girder balcony off the enemy-facing tower, two storeys up, on diagonal braces.
    let up = 2.min(storeys);
    let by = base - up * storey;
    let reach = 44 + rng.int_in(0, 16) as i32;
    let (bx0, bx1) = if side < 0 {
        (inner_x, inner_x + reach)
    } else {
        (inner_x - reach, inner_x)
    };
    fill(t, bx0, bx1, by, by + 6, m::GIRDER);
    // A rail at its end.
    let rail = if side < 0 { bx1 - 4 } else { bx0 };
    fill(t, rail, rail + 4, by - 10, by, m::GIRDER);
    // Braces: from under the balcony's end back down to the wall.
    for d in 0..reach - 6 {
        let x = if side < 0 { bx1 - 6 - d } else { bx0 + 6 + d };
        let y = by + 6 + d;
        fill(t, x - 2, x + 2, y, y + 4, m::GIRDER);
    }
    // A doorway from the tower's room out onto it.
    let dx = if side < 0 { inner_x - WALL } else { inner_x };
    fill(t, dx, dx + WALL, by - 26, by, m::AIR);
    // Its rooms for the renderer (§6.5): the hall and each tower's whole interior, slabs
    // and all, so each gets a back wall and a facade until a mole is inside.
    let r = |x0: i32, y0: i32, x1: i32, y1: i32| Room {
        min: IVec2::new(x0, y0),
        max: IVec2::new(x1, y1),
    };
    let mut rooms = alloc::vec![r(x0 + TOWER, roof + SLAB, x1 - TOWER, base)];
    for &(a, b) in &towers {
        rooms.push(r(a + WALL, ttop + SLAB, b - WALL, base));
    }
    Structure {
        kind: StructureKind::Keep,
        bounds: r(x0, ttop - 10, x1, base),
        rooms,
        wall,
    }
}
