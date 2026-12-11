//! Structures (#649): theme buildings stamped onto a generated map after the terrain pass
//! (keeps, houses, igloos, pyramid tombs, adobe houses, bunkers, temples, pods, wrecks and
//! mine shafts), built of ordinary destructible materials with rooms, floors, doorways and
//! stairs a mole can walk through.
//!
//! The sim treats them as terrain. Their rooms are reported as [`Structure`]s, so
//! presentation can hide each room behind a facade until a mole is inside (CLAUDE.md §6.5).
//! Everything is integer arithmetic on the map seed's own stream, so peers agree.

use alloc::vec;
use alloc::vec::Vec;
use tt_proto::IVec2;
use tt_proto::{MaterialId, Room, Structure, StructureKind};
use tt_rng::Pcg64;
use tt_terrain::{materials as m, MaterialFlags, Terrain};

/// The RNG domain structures draw from (off the map seed, like scenery).
pub const STRUCTURE_DOMAIN: u64 = 0x5752_5543_5455_5245; // "STRUCTURE"

/// A room's interior height: a standing mole plus headroom.
pub const ROOM_H: i32 = 30;
/// Doorway height.
const DOOR_H: i32 = 24;
/// Clearance kept between structures.
const SPACING: i32 = 160;

/// The structure kinds a theme builds, most typical first.
pub fn kinds_for(theme: &str) -> &'static [StructureKind] {
    use StructureKind::*;
    match theme {
        "grassland" => &[Keep, House, MineShaft],
        "arctic" => &[Igloo, MineShaft],
        "desert" => &[Pyramid, Adobe, MineShaft],
        "volcanic" => &[Bunker, MineShaft],
        "jungle" => &[Temple, House],
        "urban" => &[House, Bunker],
        "alien" => &[Pod],
        "underwater" => &[Wreck],
        _ => &[House, MineShaft],
    }
}

/// A local stamp: materials to write over a box of the map, `None` leaving it alone.
struct Plot {
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    px: Vec<Option<MaterialId>>,
}

impl Plot {
    fn new(x0: i32, y0: i32, w: i32, h: i32) -> Plot {
        Plot {
            x0,
            y0,
            w,
            h,
            px: vec![None; (w.max(0) * h.max(0)) as usize],
        }
    }
    fn put(&mut self, x: i32, y: i32, mat: MaterialId) {
        let (lx, ly) = (x - self.x0, y - self.y0);
        if lx >= 0 && ly >= 0 && lx < self.w && ly < self.h {
            self.px[(ly * self.w + lx) as usize] = Some(mat);
        }
    }
    /// Fill the box `[x0, x1) × [y0, y1)` in map px.
    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, mat: MaterialId) {
        for y in y0..y1 {
            for x in x0..x1 {
                self.put(x, y, mat);
            }
        }
    }
    /// An ellipse centred on `(cx, cy)`.
    fn ellipse(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, mat: MaterialId) {
        let (a, b) = (rx.max(1) as i64, ry.max(1) as i64);
        for y in cy - ry..=cy + ry {
            for x in cx - rx..=cx + rx {
                let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
                if dx * dx * b * b + dy * dy * a * a <= a * a * b * b {
                    self.put(x, y, mat);
                }
            }
        }
    }
    /// Stairs up from `(x, floor)` toward `dir` (±1): `n` steps of `(rise, run)` px, each
    /// solid down to the floor.
    fn stairs(
        &mut self,
        (x, floor): (i32, i32),
        dir: i32,
        n: i32,
        (rise, run): (i32, i32),
        mat: MaterialId,
    ) {
        for k in 1..=n {
            let sx = x + dir * (k - 1) * run;
            let (a, b) = if dir > 0 {
                (sx, sx + run)
            } else {
                (sx - run + 1, sx + 1)
            };
            self.rect(a, floor - k * rise, b, floor, mat);
        }
    }
    fn blit(&self, t: &mut Terrain) {
        for ly in 0..self.h {
            for lx in 0..self.w {
                if let Some(mat) = self.px[(ly * self.w + lx) as usize] {
                    let (x, y) = (self.x0 + lx, self.y0 + ly);
                    // Never through bedrock (anchors) or into the sea.
                    let here = t.material_at(x, y);
                    if here != m::BEDROCK && here != m::WATER {
                        t.set(x, y, mat);
                    }
                }
            }
        }
    }
}

/// The first solid row of column `x` from the top, or the height.
fn top(t: &Terrain, x: i32) -> i32 {
    (0..t.height() as i32)
        .find(|&y| t.is_solid(x, y))
        .unwrap_or(t.height() as i32)
}

/// How wide and how tall (above its floor) each kind is, and how far below its floor it
/// reaches (foundations, galleries).
fn size_of(kind: StructureKind) -> (i32, i32, i32) {
    use StructureKind::*;
    match kind {
        Keep => (84, 2 * ROOM_H + 30, 12),
        House => (92, ROOM_H + 40, 10),
        Igloo => (84, ROOM_H + 14, 8),
        Pyramid => (150, 76, 8),
        Adobe => (76, ROOM_H + 12, 8),
        Bunker => (96, ROOM_H + 12, 18),
        Temple => (120, ROOM_H + 44, 10),
        Pod => (64, ROOM_H + 30, 4),
        Wreck => (130, ROOM_H + 26, 16),
        MineShaft => (110, 44, 190),
    }
}

/// Stamp up to `want` structures for `theme` onto `t` where they fit, and return them.
/// Spawn points inside their walls are removed, and one is added on the floor of each room
/// (so moles can start inside), keeping at least `min_spawns`.
pub fn place_structures(
    t: &mut Terrain,
    theme: &str,
    want: usize,
    seed: u64,
    spawns: &mut Vec<IVec2>,
    min_spawns: usize,
) -> Vec<Structure> {
    let mut out: Vec<Structure> = Vec::new();
    if want == 0 {
        return out;
    }
    let (w, h) = (t.width() as i32, t.height() as i32);
    let water = t.water_level.floor_int() as i32;
    let kinds = kinds_for(theme);
    let mut rng = Pcg64::from_seed(seed).stream(STRUCTURE_DOMAIN);
    // Candidate sites, tried in a shuffled order.
    let step = 24;
    let mut xs: Vec<i32> = (1..w / step).map(|k| k * step).collect();
    for i in (1..xs.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        xs.swap(i, j);
    }
    let mut built = 0usize;
    for (n, &cx) in xs.iter().enumerate() {
        if built >= want {
            break;
        }
        // The main kind first, then the others in turn.
        let kind = kinds[(built + n % 2 * usize::from(kinds.len() > 1)) % kinds.len()];
        let (sw, sh, below) = size_of(kind);
        let (x0, x1) = (cx - sw / 2, cx + sw / 2);
        if x0 < 48 || x1 > w - 48 {
            continue;
        }
        if out
            .iter()
            .any(|s| x0 < s.bounds.max.x + SPACING && s.bounds.min.x - SPACING < x1)
        {
            continue;
        }
        let tops: Vec<i32> = (x0..x1).map(|x| top(t, x)).collect();
        let (lo, hi) = (
            *tops.iter().min().unwrap_or(&h),
            *tops.iter().max().unwrap_or(&h),
        );
        // Fairly level ground, open to the sky, clear of the sea (the wreck wants the
        // sea bed instead).
        let mut sorted = tops.clone();
        sorted.sort_unstable();
        let floor = sorted[sorted.len() / 2];
        let wet = kind == StructureKind::Wreck;
        // No stilts: the ground is never more than a short foundation below the floor.
        if hi - lo > 28
            || hi - floor > 18
            || hi >= h - 8
            || floor - sh < 24
            || floor + below >= h - 4
        {
            continue;
        }
        if !wet && floor >= water - 24 {
            continue;
        }
        if wet && floor < water + 40 {
            continue;
        }
        // A body of ground under it (most columns solid 14 px down), not a thin bridge.
        let deep = (x0..x1).filter(|&x| t.is_solid(x, floor + 14)).count();
        if !wet && deep * 5 < (x1 - x0) as usize * 4 {
            continue;
        }
        // Nothing overhead (an overhang, an island) within the building's height.
        let clear = (x0..x1)
            .step_by(4)
            .all(|x| (floor - sh - 16..floor - 30).all(|y| !t.is_solid(x, y)));
        if !clear {
            continue;
        }
        // Never cut into a lake (#738): the stamp leaves water standing, so a room would
        // hold a block of it hanging beside air, with a spawn point inside.
        let wet_px = |x: i32, y: i32| {
            t.material_flags(t.material_at(x, y))
                .contains(MaterialFlags::LIQUID)
        };
        let dry = (x0 - 4..x1 + 4)
            .step_by(2)
            .all(|x| (floor - sh - 4..floor + below + 4).all(|y| !wet_px(x, y)));
        if !wet && !dry {
            continue;
        }
        let Some(s) = build(t, kind, cx, floor, &mut rng) else {
            continue;
        };
        // Spawn points: none in the walls; one on each room's floor.
        let b = s.bounds;
        let before = spawns.len();
        let kept: Vec<IVec2> = spawns
            .iter()
            .copied()
            .filter(|p| !b.contains(*p, 6))
            .collect();
        if kept.len() + s.rooms.len() < min_spawns.min(before) {
            continue;
        }
        *spawns = kept;
        for r in &s.rooms {
            // The first spot from the room's left where a mole stands with headroom.
            let stand = |x: i32| {
                let feet = r.max.y - 1;
                t.is_solid(x, feet + 1)
                    && (feet - 22..=feet)
                        .all(|y| (x - 5..=x + 5).all(|xx| t.material_at(xx, y) == m::AIR))
            };
            if let Some(x) = (r.min.x + 6..r.max.x - 6).step_by(4).find(|&x| stand(x)) {
                spawns.push(IVec2::new(x, r.max.y - 1));
            }
        }
        out.push(s);
        built += 1;
    }
    spawns.sort_by_key(|p| (p.x, p.y));
    t.rebuild_meta();
    out
}

/// Stamp one structure of `kind` standing on `floor` (the feet's row) centred on `cx`.
fn build(
    t: &mut Terrain,
    kind: StructureKind,
    cx: i32,
    floor: i32,
    rng: &mut Pcg64,
) -> Option<Structure> {
    use StructureKind::*;
    let (sw, sh, below) = size_of(kind);
    let (x0, x1) = (cx - sw / 2, cx + sw / 2);
    let mut p = Plot::new(x0 - 8, floor - sh - 12, sw + 16, sh + below + 24);
    let mut rooms: Vec<Room> = Vec::new();
    let room = |ax: i32, ay: i32, bx: i32, by: i32| Room {
        min: IVec2::new(ax, ay),
        max: IVec2::new(bx, by),
    };
    // The ground under the footprint: level it to the floor (cut what stands above, fill
    // what's missing below, down into the ground), so nothing floats or is buried.
    let foundation = |p: &mut Plot, t: &Terrain, a: i32, b: i32, mat: MaterialId| {
        for x in a..b {
            let g = top(t, x);
            for y in floor..g.max(floor) + 6 {
                p.put(x, y, mat);
            }
        }
    };
    let mut wall: MaterialId;
    match kind {
        House | Adobe | Bunker => {
            let (mat, roof_mat) = match kind {
                House => (m::BRICK, m::WOOD),
                Adobe => (m::SOIL, m::WOOD),
                _ => (m::CONCRETE, m::CONCRETE),
            };
            wall = mat;
            let th = if kind == Bunker { 7 } else { 5 };
            let ceil = floor - ROOM_H;
            foundation(&mut p, t, x0, x1, mat);
            p.rect(x0, ceil - th, x1, floor, mat);
            p.rect(x0 + th, ceil, x1 - th, floor, m::AIR);
            // Doorways through both side walls.
            p.rect(x0, floor - DOOR_H, x0 + th, floor, m::AIR);
            p.rect(x1 - th, floor - DOOR_H, x1, floor, m::AIR);
            // The room spans the walls, so the doorways are part of the facade (a door
            // drawn over each; the solid wall above shows as itself).
            rooms.push(room(x0, ceil, x1, floor));
            match kind {
                House => {
                    // A gable roof of timber, overhanging the walls.
                    let peak = 30;
                    let half = sw / 2 + 6;
                    for dy in 0..peak {
                        let hw = half * (peak - dy) / peak;
                        p.rect(
                            cx - hw,
                            ceil - th - dy - 1,
                            cx + hw,
                            ceil - th - dy,
                            roof_mat,
                        );
                    }
                    // A chimney.
                    p.rect(
                        cx + half / 2,
                        ceil - th - peak + 4,
                        cx + half / 2 + 7,
                        ceil - th - 8,
                        m::BRICK,
                    );
                }
                Adobe => {
                    // Beam ends poking out under the parapet.
                    for k in 0..5 {
                        let bx = x0 + 6 + k * (sw - 12) / 4;
                        p.rect(bx - 2, ceil - th - 2, bx + 2, ceil - th + 1, roof_mat);
                    }
                    p.rect(x0 - 2, ceil - th - 5, x1 + 2, ceil - th, m::SOIL);
                }
                _ => {
                    // A thick slab roof, sloped at the ends.
                    for dy in 0..8 {
                        p.rect(
                            x0 + dy,
                            ceil - th - dy - 1,
                            x1 - dy,
                            ceil - th - dy,
                            roof_mat,
                        );
                    }
                }
            }
        }
        Keep => {
            wall = m::ROCK;
            let th = 6;
            let mid = floor - ROOM_H - th;
            let ceil = mid - ROOM_H;
            foundation(&mut p, t, x0, x1, m::ROCK);
            p.rect(x0, ceil - th, x1, floor, m::ROCK);
            p.rect(x0 + th, floor - ROOM_H, x1 - th, floor, m::AIR);
            p.rect(x0 + th, ceil, x1 - th, mid, m::AIR);
            p.rect(x0, floor - DOOR_H, x0 + th, floor, m::AIR);
            p.rect(x1 - th, floor - DOOR_H, x1, floor, m::AIR);
            // Stairs up the right side through a hatch in the upper floor.
            let steps = (ROOM_H + th) / 6;
            let sx = x1 - th - 1 - steps * 7;
            p.stairs((sx, floor), 1, steps, (6, 7), m::ROCK);
            p.rect(x1 - th - 30, mid, x1 - th, floor - ROOM_H, m::AIR);
            rooms.push(room(x0, floor - ROOM_H, x1, floor));
            rooms.push(room(x0 + th, ceil, x1 - th, mid));
            // Battlements.
            let mut x = x0;
            while x < x1 {
                p.rect(x, ceil - th - 9, (x + 8).min(x1), ceil - th, m::ROCK);
                x += 14;
            }
        }
        Igloo => {
            wall = m::ICE;
            foundation(&mut p, t, x0 + 6, x1 - 6, m::ICE);
            let (rx, ry) = (sw / 2 - 4, ROOM_H + 12);
            p.ellipse(cx, floor, rx, ry, m::ICE);
            // Ice blocks: a darker seam every few rows is the renderer's (ice facets).
            let (ax, bx) = (cx - rx + 14, cx + rx - 14);
            p.rect(ax, floor - ROOM_H + 2, bx, floor, m::AIR);
            // The entrance tunnel on one side.
            let side = if rng.below(2) == 0 { -1 } else { 1 };
            let (ex0, ex1) = if side < 0 {
                (cx - rx - 2, ax)
            } else {
                (bx, cx + rx + 2)
            };
            p.rect(ex0, floor - DOOR_H + 2, ex1, floor, m::AIR);
            for x in ex0..ex1 {
                p.put(x, floor - DOOR_H + 1, m::ICE);
            }
            // The tunnel is part of the room, up to the shell's outer face.
            let (ra, rb) = if side < 0 {
                (cx - rx + 3, bx)
            } else {
                (ax, cx + rx - 3)
            };
            rooms.push(room(ra, floor - ROOM_H + 2, rb, floor));
        }
        Pyramid | Temple => {
            let mat = if kind == Pyramid { m::STRATA } else { m::ROCK };
            wall = mat;
            foundation(&mut p, t, x0, x1, mat);
            // Tiers at least as tall as a room less a doorway, so the passage only ever
            // runs under one face (see the room below).
            let tiers = if kind == Pyramid { 5 } else { 4 };
            let tier_h = sh / tiers;
            for k in 0..tiers {
                let inset = k * (sw / 2 - 12) / tiers;
                p.rect(
                    x0 + inset,
                    floor - (k + 1) * tier_h,
                    x1 - inset,
                    floor - k * tier_h,
                    mat,
                );
            }
            if kind == Temple {
                // A shrine on top.
                let top_y = floor - tiers * tier_h;
                p.rect(cx - 14, top_y - 18, cx + 14, top_y, mat);
                p.rect(cx - 8, top_y - 14, cx + 8, top_y, m::AIR);
            }
            // The chamber, and a passage in from one side.
            let (ax, bx) = (cx - 28, cx + 28);
            p.rect(ax, floor - ROOM_H, bx, floor, m::AIR);
            let side = if rng.below(2) == 0 { -1 } else { 1 };
            // The passage in from the side, hidden with the chamber as far as the face of
            // the highest tier it passes under (beyond that it's open air: the porch).
            let inset = ((DOOR_H - 1) / tier_h) * (sw / 2 - 12) / tiers;
            let (ra, rb) = if side < 0 {
                p.rect(x0 - 2, floor - DOOR_H, ax, floor, m::AIR);
                (x0 + inset + 2, bx)
            } else {
                p.rect(bx, floor - DOOR_H, x1 + 2, floor, m::AIR);
                (ax, x1 - inset - 2)
            };
            rooms.push(room(ra, floor - ROOM_H, rb, floor));
        }
        Pod => {
            wall = m::GIRDER;
            let lift = 16;
            let f = floor - lift;
            // Legs.
            for lx in [x0 + 8, cx - 2, x1 - 12] {
                p.rect(lx, f, lx + 4, floor + 4, m::GIRDER);
            }
            p.ellipse(cx, f - ROOM_H / 2, sw / 2, ROOM_H / 2 + 10, m::GIRDER);
            let (ax, bx) = (cx - sw / 2 + 12, cx + sw / 2 - 12);
            p.rect(ax, f - ROOM_H, bx, f, m::AIR);
            // A hatch on the side, a jump up from the ground.
            p.rect(bx, f - DOOR_H, x1 + 2, f, m::AIR);
            p.rect(bx, f, x1 + 2, f + 3, m::GIRDER);
            rooms.push(room(ax, f - ROOM_H, x1 - 2, f));
        }
        Wreck => {
            wall = m::WOOD;
            // The hull: the lower half of an ellipse, lying on the sea bed, with a deck.
            let deck = floor - ROOM_H - 6;
            for x in x0..x1 {
                let u = (x - cx) as i64;
                let a = (sw / 2) as i64;
                // depth of the hull below the deck at this column
                let d = (((a * a - u * u).max(0) * 36 * 36) / (a * a)) as i32;
                let d = isqrt(d).min(ROOM_H + 12);
                p.rect(x, deck, x + 1, deck + 6 + d, m::WOOD);
            }
            foundation(&mut p, t, x0 + 20, x1 - 20, m::WOOD);
            let (ax, bx) = (cx - sw / 2 + 24, cx + sw / 2 - 24);
            p.rect(ax, deck + 5, bx, deck + 5 + ROOM_H - 4, m::AIR);
            // A hole stove in the side, and the stump of a mast.
            p.rect(bx - 2, deck + 12, bx + 16, deck + 5 + ROOM_H - 6, m::AIR);
            p.rect(cx - 2, deck - 24, cx + 2, deck, m::WOOD);
            rooms.push(room(ax, deck + 5, bx, deck + 1 + ROOM_H));
        }
        MineShaft => {
            wall = m::WOOD;
            // A gallows over the shaft: one post and a beam out over the mouth, with a brace.
            // Two legs under the beam boxed the shaft in from the surface (#743).
            let sx0 = cx - 9;
            let sx1 = cx + 9;
            // The shaft down, dug from above the ground (the site may stand a little
            // higher than its floor, which left a lip roofing the shaft over, #743), lined
            // with timber props every 30 px.
            let depth = 120 + rng.below(50) as i32;
            p.rect(sx0, floor - 36, sx1, floor + depth, m::AIR);
            p.rect(sx0 - 6, floor - 40, sx0 - 2, floor, m::WOOD);
            p.rect(sx0 - 10, floor - 44, sx1 + 4, floor - 40, m::WOOD);
            p.rect(sx0 - 2, floor - 40, sx0 + 2, floor - 36, m::WOOD);
            let mut y = floor + 26;
            while y < floor + depth - 10 {
                p.rect(sx0 - 3, y, sx0, y + 4, m::WOOD);
                p.rect(sx1, y, sx1 + 3, y + 4, m::WOOD);
                y += 30;
            }
            // A gallery off the bottom to one side, propped, with a landing at its door.
            let side = if rng.below(2) == 0 { -1 } else { 1 };
            let g = floor + depth;
            let (ax, bx) = if side < 0 {
                (cx - 54, sx0)
            } else {
                (sx1, cx + 54)
            };
            p.rect(ax, g - ROOM_H, bx, g, m::AIR);
            p.rect(ax - 2, g, bx + 2, g + 4, m::WOOD);
            p.rect(sx0 - 2, g, sx1 + 2, g + 4, m::WOOD);
            let mut x = ax + 10;
            while x < bx - 6 {
                // A cap on short struts under the roof: full-height props were walls that
                // sealed moles in (#743).
                p.rect(x - 4, g - ROOM_H, x + 7, g - ROOM_H + 3, m::WOOD);
                p.rect(x - 4, g - ROOM_H + 3, x - 2, g - ROOM_H + 6, m::WOOD);
                p.rect(x + 5, g - ROOM_H + 3, x + 7, g - ROOM_H + 6, m::WOOD);
                x += 26;
            }
            // Only the gallery hides; the shaft is open to the sky. Its facade is the
            // ground it was dug into.
            rooms.push(room(ax, g - ROOM_H, bx, g));
            let ground = t.material_at((ax + bx) / 2, g - ROOM_H / 2);
            if ground != m::AIR {
                wall = ground;
            }
            // Dug into solid ground: the shaft, its walls and the gallery all solid before
            // they're cut (no shaft down into a cave or through an arch).
            let solid = |x0: i32, x1: i32, y0: i32, y1: i32| {
                (y0..y1)
                    .step_by(4)
                    .all(|y| (x0..x1).step_by(4).all(|x| t.is_solid(x, y)))
            };
            if !solid(sx0 - 8, sx1 + 8, floor + 4, g + 6)
                || !solid(ax - 8, bx + 8, g - ROOM_H - 8, g + 6)
            {
                return None;
            }
        }
    }
    p.blit(t);
    let bounds = Room {
        min: IVec2::new(p.x0, p.y0),
        max: IVec2::new(p.x0 + p.w, p.y0 + p.h),
    };
    Some(Structure {
        kind,
        bounds,
        rooms,
        wall,
    })
}

/// Integer square root (floor).
fn isqrt(v: i32) -> i32 {
    (v.max(0) as u32).isqrt() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_fixed::Fx;
    use tt_terrain::MaterialTable;

    fn hills() -> Terrain {
        let mut t = Terrain::new(2048, 512, &MaterialTable::standard());
        t.fill_with(|x, y| {
            let g = 300 + ((x / 200) % 2) * 6;
            if y >= g {
                m::SOIL
            } else {
                let _ = x;
                m::AIR
            }
        });
        t.water_level = Fx::from_int(480);
        t
    }

    #[test]
    fn every_theme_builds_structures_with_rooms_of_air() {
        for theme in [
            "grassland",
            "arctic",
            "desert",
            "volcanic",
            "jungle",
            "urban",
            "alien",
            "x",
        ] {
            let mut t = hills();
            let mut spawns = Vec::new();
            let s = place_structures(&mut t, theme, 3, 7, &mut spawns, 0);
            assert!(!s.is_empty(), "{theme}: built something");
            for st in &s {
                assert!(!st.rooms.is_empty());
                for r in &st.rooms {
                    let mid = IVec2::new(r.min.x + 4, r.max.y - 2);
                    assert!(
                        !t.is_solid(mid.x, mid.y),
                        "{theme} {:?}: room is air",
                        st.kind
                    );
                    assert!(r.max.y - r.min.y >= ROOM_H - 4, "standing room");
                    assert!(t.is_solid(mid.x, r.max.y), "{theme} {:?}: a floor", st.kind);
                }
            }
            assert!(!spawns.is_empty(), "{theme}: moles can start inside");
            for p in &spawns {
                assert!(
                    !t.is_solid(p.x, p.y) && t.is_solid(p.x, p.y + 1),
                    "{theme}: standable"
                );
            }
        }
    }

    #[test]
    fn structures_are_deterministic() {
        let (mut a, mut b) = (hills(), hills());
        let sa = place_structures(&mut a, "grassland", 3, 11, &mut Vec::new(), 0);
        let sb = place_structures(&mut b, "grassland", 3, 11, &mut Vec::new(), 0);
        assert_eq!(sa, sb);
        assert_eq!(a.state_hash(), b.state_hash());
    }
}

#[cfg(test)]
mod door_tests {
    use super::*;
    use tt_fixed::Fx;
    use tt_terrain::MaterialTable;

    #[test]
    fn houses_have_doorways() {
        let mut t = Terrain::new(2048, 512, &MaterialTable::standard());
        t.fill_with(|_, y| if y >= 300 { m::SOIL } else { m::AIR });
        t.water_level = Fx::from_int(480);
        let s = place_structures(&mut t, "urban", 3, 3, &mut Vec::new(), 0);
        for st in s.iter().filter(|s| s.kind == StructureKind::House) {
            let r = st.rooms[0];
            let (y, l, rr) = (r.max.y - 5, r.min.x - 3, r.max.x + 2);
            assert!(!t.is_solid(l, y), "left door at {l},{y}: {:?}", st);
            assert!(!t.is_solid(rr, y), "right door");
        }
    }
}
