//! Set pieces (#696): landmarks on a generated map that players can use to make plays,
//! built from systems the sim already has, so there is no special code for them in a match:
//!
//! - **Hanging boulder**: a rock slung under a ceiling (an overhang, an arch, a cave roof)
//!   on a thin girder chain. Cut the chain and the boulder is loose ground: it falls as
//!   debris (§5.2) and crushes whoever is under it.
//! - **Dam**: a wall at the lip of a ledge holding back a reservoir. Breach it and the
//!   liquid automaton (§8.2) floods the ground below.
//! - **Ammo dump**: a row of oil barrels on level ground, which chain (§9.3).
//! - **Vent** (#730): a geyser (grassland, jungle, arctic) or a lava vent (volcanic, alien)
//!   in a low rock rim on level ground. The sim erupts it every few turns, telegraphed a
//!   turn ahead (`tt_sim::vents`); mapgen only builds the rim and picks its schedule.
//!
//! Placed after structures and before objects, on the map seed's own stream, keeping the
//! spawn count, and only on open ground; integer arithmetic only.

use alloc::vec::Vec;
use tt_proto::{IVec2, MaterialId};
use tt_rng::Pcg64;
use tt_terrain::{materials as m, Terrain};

/// The RNG domain set pieces draw from (off the map seed).
pub const SETPIECE_DOMAIN: u64 = 0x5345_5450_4945_4345; // "SETPIECE"

/// What a set piece is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetPieceKind {
    /// A boulder on a chain; `at` is the boulder's centre.
    Boulder,
    /// A dam; `at` is the top of the wall's middle.
    Dam,
    /// A barrel dump; `at` is its middle, on the ground.
    AmmoDump,
    /// A geyser or lava vent (#730); `at` is its mouth.
    Vent,
}

/// A vent the sim should erupt (#730).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VentPoint {
    /// The mouth: the air pixel just above the floor of its pit.
    pub at: IVec2,
    /// Lava rather than water.
    pub lava: bool,
    /// Turns between eruptions (3–5).
    pub period: u8,
    /// Turns until the first eruption (2 to `period + 1`), so vents don't erupt together.
    pub first: u8,
}

/// One placed set piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetPiece {
    /// Its kind.
    pub kind: SetPieceKind,
    /// Where it is (see [`SetPieceKind`]).
    pub at: IVec2,
}

/// What [`place_set_pieces`] made.
#[derive(Clone, Debug, Default)]
pub struct SetPieces {
    /// Every piece, for presentation, tools and tests.
    pub pieces: Vec<SetPiece>,
    /// Where barrels stand (centre of their foot), for the sim to place.
    pub barrels: Vec<IVec2>,
    /// Vents (#730), for the sim to erupt.
    pub vents: Vec<VentPoint>,
}

/// Barrels in a dump, and the gap from one to the next (a barrel is ~10 px wide).
const DUMP_BARRELS: i32 = 6;
const DUMP_PITCH: i32 = 12;
/// Clearance from spawn points for a dump and from each other piece.
const DUMP_CLEAR: i32 = 64;
const SPACING: i32 = 220;

fn top(t: &Terrain, x: i32) -> i32 {
    (0..t.height() as i32)
        .find(|&y| t.is_solid(x, y))
        .unwrap_or(t.height() as i32)
}

fn air(t: &Terrain, x: i32, y: i32) -> bool {
    t.material_at(x, y) == m::AIR
}

/// Whether a theme's vents are lava (`Some(true)`), geysers (`Some(false)`) or absent.
pub fn vent_kind(theme: &str) -> Option<bool> {
    match theme {
        "volcanic" | "alien" => Some(true),
        "grassland" | "jungle" | "arctic" => Some(false),
        _ => None,
    }
}

/// Half the width of a vent's rim, px.
pub const VENT_RIM: i32 = 12;

/// Build a vent's rim on level ground whose surface is at `floor` (the first solid row)
/// around `x`: a low mound of rock, highest beside the mouth, with a pit 5 px wide down
/// into the ground. Writes rock into air and carves the pit; returns the mouth.
pub fn build_vent(t: &mut Terrain, x: i32, floor: i32) -> IVec2 {
    for dx in -VENT_RIM..=VENT_RIM {
        let a = dx.abs();
        let rise = if a <= 2 {
            0
        } else {
            (7 - (a - 3) * 7 / (VENT_RIM - 2)).max(1)
        };
        for y in floor - rise..floor {
            if air(t, x + dx, y) {
                t.set(x + dx, y, m::ROCK);
            }
        }
    }
    // The pit: 5 wide, 4 deep, lined with rock so a crater test still finds the vent.
    for dx in -2..=2 {
        for y in floor - 7..floor + 4 {
            t.set(x + dx, y, m::AIR);
        }
        t.set(x + dx, floor + 4, m::ROCK);
    }
    IVec2::new(x, floor + 3)
}

/// What a dam is built of, by theme: wood burns (#689), ice melts.
pub fn dam_material(theme: &str) -> MaterialId {
    match theme {
        "urban" | "volcanic" | "alien" => m::CONCRETE,
        "arctic" => m::ICE,
        "jungle" | "grassland" => m::WOOD,
        _ => m::BRICK,
    }
}

/// Hang a boulder of radius `r` on a chain `len` px long from the ceiling at
/// `(x, ceiling)` (the lowest solid pixel of the roof). Writes into air only.
pub fn hang_boulder(t: &mut Terrain, x: i32, ceiling: i32, len: i32, r: i32) -> IVec2 {
    // The chain: links of girder 3 px wide, every other row a 5 px wide link, so it reads as
    // chain and is thin enough for any blast to cut.
    for k in 0..=len {
        let y = ceiling + k;
        let half = if (k / 3) % 2 == 0 { 1 } else { 2 };
        for dx in -half..=half {
            if air(t, x + dx, y) {
                t.set(x + dx, y, m::GIRDER);
            }
        }
    }
    let cy = ceiling + len + r - 1;
    for dy in -r..=r {
        for dx in -r..=r {
            // A slightly flattened, lumpy rock.
            let lump = ((dx * 7 + dy * 13).rem_euclid(5) - 2).abs() / 2;
            if dx * dx + dy * dy * 5 / 4 <= (r - lump) * (r - lump) && air(t, x + dx, cy + dy) {
                t.set(x + dx, cy + dy, m::ROCK);
            }
        }
    }
    IVec2::new(x, cy)
}

/// Build a dam: a wall of `mat` `thick` px thick at its crest (`level - 6`) standing on the
/// ground from column `x0` towards `dir` (±1), its valley face battered out toward its foot, and fill the reservoir behind it (the
/// columns from the wall on, while the ground is below `level`) with water up to `level`,
/// sealed with rock underneath. Returns the wall's middle top.
pub fn build_dam(
    t: &mut Terrain,
    x0: i32,
    dir: i32,
    level: i32,
    thick: i32,
    reservoir: i32,
    mat: MaterialId,
) -> IVec2 {
    let crest = level - 6;
    // The wall, with a battered face widening down the valley side, so it reads as a dam.
    let foot = top(t, x0) + 6;
    for y in crest..foot {
        let batter = (y - crest) / 3;
        for k in -batter..thick {
            let x = x0 + dir * k;
            if k >= 0 || air(t, x, y) {
                t.set(x, y, mat);
            }
        }
    }
    for k in thick..thick + reservoir {
        let x = x0 + dir * k;
        let floor = top(t, x);
        for y in level..floor {
            if air(t, x, y) {
                t.set(x, y, m::WATER);
            }
        }
        // Seal the bed: a little rock under the water, never over caves' air below.
        for y in floor..floor + 8 {
            if air(t, x, y) {
                t.set(x, y, m::ROCK);
            }
        }
    }
    IVec2::new(x0 + dir * thick / 2, crest)
}

/// Whether moles can't be stranded by a piece covering `x0..=x1`, `y0..=y1`: the spawn
/// points in it are removed, as long as at least `min_spawns` remain. Returns `false` (and
/// leaves `spawns` alone) otherwise.
fn clear_spawns(spawns: &mut Vec<IVec2>, x0: i32, x1: i32, y0: i32, y1: i32, min: usize) -> bool {
    let inside = |p: &IVec2| p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1;
    let n = spawns.iter().filter(|p| inside(p)).count();
    if spawns.len() - n < min {
        return false;
    }
    spawns.retain(|p| !inside(p));
    true
}

/// Place up to one of each set piece where they fit (more on wide maps), on `seed`'s
/// stream. `rate` scales how many are tried (the scheme's object density; 0 places none).
pub fn place_set_pieces(
    t: &mut Terrain,
    theme: &str,
    seed: u64,
    spawns: &mut Vec<IVec2>,
    min_spawns: usize,
    want: usize,
) -> SetPieces {
    let mut out = SetPieces::default();
    if want == 0 {
        return out;
    }
    let (w, h) = (t.width() as i32, t.height() as i32);
    let water = (t.water_level.floor_int() as i32).min(h);
    let mut rng = Pcg64::from_seed(seed).stream(SETPIECE_DOMAIN);
    let mut xs: Vec<i32> = (1..w / 16)
        .map(|k| k * 16)
        .filter(|&x| x > 96 && x < w - 96)
        .collect();
    for i in (1..xs.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        xs.swap(i, j);
    }
    let far = |out: &SetPieces, x: i32| out.pieces.iter().all(|p| (p.at.x - x).abs() >= SPACING);

    // Boulders: under a roof with a long drop to a floor beneath.
    let mut boulders = 0;
    for &x in &xs {
        if boulders >= want || !far(&out, x) {
            continue;
        }
        let t0 = top(t, x);
        if t0 >= water {
            continue;
        }
        // The first roof under the surface: solid, then 24+ px of air below it.
        let Some(ceil) = (t0..water - 120)
            .find(|&y| t.is_solid(x, y) && (y + 1..y + 24).all(|yy| air(t, x, yy)))
        else {
            continue;
        };
        let r = rng.int_in(11, 16) as i32;
        let len = rng.int_in(14, 30) as i32;
        let bottom = ceil + len + 2 * r;
        // Room for the rock (and a swing's worth beside it), and a floor well below it.
        let chain_clear = (ceil + 1..ceil + len).all(|y| (x - 2..=x + 2).all(|xx| air(t, xx, y)));
        let rock_clear =
            (ceil + len..=bottom + 40).all(|y| (x - r - 4..=x + r + 4).all(|xx| air(t, xx, y)));
        let room = chain_clear && rock_clear;
        if !room {
            continue;
        }
        let Some(floor) = (bottom + 40..water).find(|&y| t.is_solid(x, y)) else {
            continue;
        };
        if floor - bottom > 260 {
            continue; // too far up to read as a trap
        }
        if !clear_spawns(spawns, x - r, x + r, ceil, bottom, min_spawns) {
            continue;
        }
        let at = hang_boulder(t, x, ceil, len, r);
        out.pieces.push(SetPiece {
            kind: SetPieceKind::Boulder,
            at,
        });
        boulders += 1;
    }

    // Dams: at the lip of a ledge, holding a reservoir on the shelf behind it.
    let mat = dam_material(theme);
    let mut dams = 0;
    for &x in &xs {
        if dams >= want.div_ceil(2) || !far(&out, x) || mat == m::ICE && rng.below(2) == 0 {
            continue;
        }
        for dir in [1, -1] {
            let lip = top(t, x);
            // A drop on the outside (the valley it will flood).
            let below = top(t, x - dir * 40);
            if below < lip + 30 || lip >= water - 40 {
                continue;
            }
            let height = rng.int_in(22, 34) as i32;
            let level = lip - height + 4;
            let thick = 10;
            // The reservoir: from the wall on, ground under `level` until it rises over it.
            let mut k = thick;
            while k < 300 && top(t, x + dir * k) > level {
                k += 1;
            }
            let reservoir = k - thick;
            if k >= 300 || reservoir < 50 {
                continue;
            }
            // Held at the far end by the land itself, not a spire or a post.
            if !(k..k + 32).all(|kk| top(t, x + dir * kk) <= level) {
                continue;
            }
            // A real reservoir: the shelf behind the wall lies well under the level.
            let depth: i32 = (thick..k).map(|kk| top(t, x + dir * kk) - level).sum();
            if depth / reservoir < 10 {
                continue;
            }
            // Sealed: the reservoir's bed is ground all the way down a little.
            let sealed = (thick..k).all(|kk| {
                let xx = x + dir * kk;
                let f = top(t, xx);
                f < water - 10 && (f..f + 16).all(|y| t.is_solid(xx, y))
            });
            // Open sky over the wall and the water.
            let open =
                (0..k).all(|kk| (0..level).all(|y| air(t, x + dir * kk, y) || y < level - 200));
            if !sealed || !open {
                continue;
            }
            // The wall's battered face reaches out over the lip on the valley side.
            let face = x - dir * (height / 3 + 4);
            let (xa, xb) = (face.min(x + dir * k), face.max(x + dir * k));
            let deepest = (thick..k)
                .map(|kk| top(t, x + dir * kk))
                .max()
                .unwrap_or(lip);
            if !clear_spawns(
                spawns,
                xa,
                xb,
                level - 30,
                deepest.max(lip) + 16,
                min_spawns,
            ) {
                continue;
            }
            let at = build_dam(t, x, dir, level, thick, reservoir, mat);
            out.pieces.push(SetPiece {
                kind: SetPieceKind::Dam,
                at,
            });
            dams += 1;
            break;
        }
    }

    // Ammo dumps: a row of barrels on level, open ground, clear of the spawns.
    let run = DUMP_BARRELS * DUMP_PITCH;
    let mut dumps = 0;
    for &x in &xs {
        if dumps >= want.div_ceil(2) || !far(&out, x) {
            continue;
        }
        let x0 = x - run / 2;
        let tops: Vec<i32> = (x0..x0 + run).map(|xx| top(t, xx)).collect();
        let (lo, hi) = (
            tops.iter().copied().min().unwrap_or(h),
            tops.iter().copied().max().unwrap_or(h),
        );
        if hi - lo > 4 || hi >= water - 8 {
            continue;
        }
        if (x0..x0 + run).any(|xx| (hi - 40..hi).any(|y| !air(t, xx, y))) {
            continue;
        }
        // Nobody starts beside it: the candidates round it go.
        let (c0, c1) = (x - DUMP_CLEAR, x + DUMP_CLEAR);
        if !clear_spawns(spawns, c0, c1, hi - DUMP_CLEAR, hi + DUMP_CLEAR, min_spawns) {
            continue;
        }
        for k in 0..DUMP_BARRELS {
            let bx = x0 + DUMP_PITCH / 2 + k * DUMP_PITCH;
            out.barrels.push(IVec2::new(bx, top(t, bx) - 1));
        }
        out.pieces.push(SetPiece {
            kind: SetPieceKind::AmmoDump,
            at: IVec2::new(x, hi - 1),
        });
        dumps += 1;
    }

    // Vents: level ground open to the sky, by theme.
    if let Some(lava) = vent_kind(theme) {
        let mut vents = 0;
        for &x in &xs {
            if vents >= want.div_ceil(2) || !far(&out, x) {
                continue;
            }
            let tops: Vec<i32> = (x - VENT_RIM..=x + VENT_RIM).map(|xx| top(t, xx)).collect();
            let (lo, hi) = (
                tops.iter().copied().min().unwrap_or(h),
                tops.iter().copied().max().unwrap_or(h),
            );
            // Ground that stays ground under the pit: no liquid, no built material.
            let floor = top(t, x);
            let ground = (floor..floor + 12).all(|y| {
                let mat = t.material_at(x, y);
                mat == m::SOIL
                    || mat == m::ROCK
                    || mat == m::STRATA
                    || mat == m::SAND
                    || mat == m::SNOW
            });
            if hi - lo > 5 || hi >= water - 20 || !ground {
                continue;
            }
            // A column it can throw a mole up through.
            if (x - 16..=x + 16).any(|xx| (lo - 140..lo).any(|y| y >= 0 && !air(t, xx, y))) {
                continue;
            }
            if !clear_spawns(spawns, x - 40, x + 40, lo - 60, hi + 20, min_spawns) {
                continue;
            }
            let at = build_vent(t, x, floor);
            let period = rng.int_in(3, 5) as u8;
            let first = rng.int_in(2, i64::from(period) + 1) as u8;
            out.vents.push(VentPoint {
                at,
                lava,
                period,
                first,
            });
            out.pieces.push(SetPiece {
                kind: SetPieceKind::Vent,
                at,
            });
            vents += 1;
        }
    }
    out
}
