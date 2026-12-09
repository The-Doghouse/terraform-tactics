//! Basic spawn-point solve (§6.2): walkable surface with headroom, above water, not on a
//! hazard, spaced apart. Full reachability validation is Phase 4 (#40).

use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId};
use tt_terrain::{MaterialFlags, Terrain};

/// Geometry of a valid spawn. Defaults match the scheme defaults of §4.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnRules {
    /// Air pixels required above the feet (worm height plus margin).
    pub headroom: u32,
    /// Footprint half-width: columns `x - half_width ..= x + half_width` must all have ground.
    pub half_width: u32,
    /// Max ground height difference within the footprint (`scheme.max_step_px`).
    pub max_step: u32,
    /// Minimum distance between two spawn points.
    pub spacing: u32,
    /// No spawns within this many pixels of the left/right map edge.
    pub edge_margin: u32,
    /// Feet must be at least this far above the sea surface.
    pub water_clearance: u32,
}

impl Default for SpawnRules {
    fn default() -> Self {
        SpawnRules {
            headroom: 24,
            half_width: 5,
            max_step: 7,
            spacing: 20,
            edge_margin: 24,
            water_clearance: 8,
        }
    }
}

/// Top of the ground in column `x` within `[y - step, y + step]` nearest to `y`: the `g` with
/// `solid(x, g) && !solid(x, g - 1)`.
fn ground_near(t: &Terrain, x: i32, y: i32, step: i32) -> Option<i32> {
    let top = |g: i32| t.is_solid(x, g) && !t.is_solid(x, g - 1);
    (0..=step).find_map(|d| {
        if top(y + d) {
            Some(y + d)
        } else if d > 0 && top(y - d) {
            Some(y - d)
        } else {
            None
        }
    })
}

fn is_air(t: &Terrain, x: i32, y: i32) -> bool {
    t.material_at(x, y) == MaterialId::AIR
}

/// Whether a worm can stand with its feet at `(x, y - 1)` on ground pixel `(x, y)`.
fn standable(t: &Terrain, x: i32, y: i32, r: &SpawnRules, water_y: i32) -> bool {
    if y - 1 > water_y - r.water_clearance as i32 {
        return false;
    }
    if t.material_flags(t.material_at(x, y))
        .contains(MaterialFlags::HAZARD)
    {
        return false;
    }
    let (hw, step, head) = (r.half_width as i32, r.max_step as i32, r.headroom as i32);
    for dx in -hw..=hw {
        let Some(g) = ground_near(t, x + dx, y, step) else {
            return false;
        };
        if t.material_flags(t.material_at(x + dx, g))
            .contains(MaterialFlags::HAZARD)
        {
            return false;
        }
        // Air (not liquid) from the top of the worm's box down to this column's ground.
        if !(y - head..g).all(|yy| is_air(t, x + dx, yy)) {
            return false;
        }
    }
    true
}

/// Spawn points (the worm's feet: the lowest air pixel, solid ground directly below), in
/// column-major order (`x` ascending, then `y`), at least `rules.spacing` apart.
///
/// Every surface in a column is considered, so caverns and overhangs yield points too.
/// Deterministic: a pure function of the terrain.
pub fn solve_spawn_points(t: &Terrain, rules: &SpawnRules) -> Vec<IVec2> {
    let (w, h) = (t.width() as i32, t.height() as i32);
    let water_y = t.water_level.floor_int().clamp(0, h as i64) as i32;
    let margin = (rules.edge_margin as i32).max(rules.half_width as i32 + 1);
    let spacing_sq = rules.spacing as i64 * rules.spacing as i64;
    let mut out: Vec<IVec2> = Vec::new();
    for x in margin..w - margin {
        let mut above_solid = t.is_solid(x, 0);
        for y in 1..h {
            let solid = t.is_solid(x, y);
            if solid && !above_solid && standable(t, x, y, rules, water_y) {
                let p = IVec2::new(x, y - 1);
                // `out` is x-sorted: only the tail within `spacing` columns can be too close.
                let close = out
                    .iter()
                    .rev()
                    .take_while(|q| p.x - q.x < rules.spacing as i32)
                    .any(|q| {
                        let (dx, dy) = ((p.x - q.x) as i64, (p.y - q.y) as i64);
                        dx * dx + dy * dy < spacing_sq
                    });
                if !close {
                    out.push(p);
                }
            }
            above_solid = solid;
        }
    }
    out
}

/// Domain of the object-placement stream (forked from `Pcg64::from_seed(params.seed)`).
pub const OBJECT_DOMAIN: u64 = 0x6f62_6a65_6374_7321; // "objects!"

/// Keep objects this far from every spawn point, px (no worm starts next to a mine).
pub const OBJECT_SPAWN_CLEARANCE: i64 = 64;

/// Surface points for map objects (mines, barrels; §9.3). `density` in `[0, 1]` samples that
/// share of the standable spots, halved, so 1.0 is busy but not wall-to-wall. Each chosen
/// point **removes the spawn points within [`OBJECT_SPAWN_CLEARANCE`]** of it, so no worm
/// starts next to a mine, but a point is skipped if that would leave fewer than `min_spawns`.
/// The choice comes from a stream of `seed`, and the result is sorted by `(x, y)`, so it is
/// deterministic.
/// None go within [`OBJECT_SPAWN_CLEARANCE`] of a room in `keep_out` (#530: a fort's rooms,
/// where the moles start).
pub fn object_points(
    t: &Terrain,
    spawns: &mut Vec<IVec2>,
    density: Fx,
    seed: u64,
    min_spawns: usize,
    keep_out: &[tt_proto::Room],
) -> Vec<IVec2> {
    if density <= Fx::ZERO {
        return Vec::new();
    }
    let rules = SpawnRules {
        headroom: 12,
        half_width: 3,
        spacing: 28,
        ..SpawnRules::default()
    };
    let mut cands = solve_spawn_points(t, &rules);
    let want = (density.min(Fx::ONE) * (cands.len() as i32) / 2).floor_int() as usize;
    let mut rng = tt_rng::Pcg64::from_seed(seed).stream(OBJECT_DOMAIN);
    // Partial Fisher-Yates: the first `want` entries are a uniform sample.
    for i in 0..want.min(cands.len()) {
        let j = i + rng.below((cands.len() - i) as u64) as usize;
        cands.swap(i, j);
    }
    cands.truncate(want);
    let clear = OBJECT_SPAWN_CLEARANCE * OBJECT_SPAWN_CLEARANCE;
    let near = |p: &IVec2, s: &IVec2| {
        let (dx, dy) = ((p.x - s.x) as i64, (p.y - s.y) as i64);
        dx * dx + dy * dy < clear
    };
    let mut out = Vec::new();
    for p in cands {
        let pad = OBJECT_SPAWN_CLEARANCE as i32;
        if keep_out.iter().any(|r| r.contains(p, pad)) {
            continue;
        }
        let crowded = spawns.iter().filter(|s| near(&p, s)).count();
        if spawns.len() - crowded >= min_spawns {
            spawns.retain(|s| !near(&p, s));
            out.push(p);
        }
    }
    out.sort_by_key(|p| (p.x, p.y));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_fixed::Fx;
    use tt_terrain::{materials as m, MaterialTable};

    fn flat(ground_y: i32, w: u32, h: u32) -> Terrain {
        let mut t = Terrain::new(w, h, &MaterialTable::standard());
        t.fill_with(|_, y| if y >= ground_y { m::SOIL } else { m::AIR });
        t
    }

    #[test]
    fn flat_ground_is_evenly_spaced() {
        let t = flat(100, 400, 200);
        let r = SpawnRules::default();
        let pts = solve_spawn_points(&t, &r);
        assert!(!pts.is_empty());
        for p in &pts {
            assert_eq!(p.y, 99);
            assert!(t.is_solid(p.x, p.y + 1) && !t.is_solid(p.x, p.y));
        }
        for w in pts.windows(2) {
            assert_eq!(w[1].x - w[0].x, r.spacing as i32);
        }
        assert_eq!(pts[0].x, r.edge_margin as i32);
    }

    #[test]
    fn rejects_water_hazard_and_low_ceiling() {
        let r = SpawnRules::default();
        // Ground below the sea.
        let mut t = flat(100, 400, 200);
        t.water_level = Fx::from_int(95);
        assert!(solve_spawn_points(&t, &r).is_empty());
        // Lava floor.
        let mut t = Terrain::new(400, 200, &MaterialTable::standard());
        t.fill_with(|_, y| if y >= 100 { m::LAVA } else { m::AIR });
        assert!(solve_spawn_points(&t, &r).is_empty());
        // 10-px tunnel: no headroom.
        let mut t = Terrain::new(400, 200, &MaterialTable::standard());
        t.fill_with(|_, y| {
            if (90..100).contains(&y) {
                m::AIR
            } else {
                m::ROCK
            }
        });
        assert!(solve_spawn_points(&t, &r).is_empty());
    }

    #[test]
    fn steep_slope_rejected_gentle_accepted() {
        let r = SpawnRules::default();
        let slope = |num: i32| {
            let mut t = Terrain::new(400, 400, &MaterialTable::standard());
            t.fill_with(|x, y| {
                if y >= 50 + x * num / 4 {
                    m::SOIL
                } else {
                    m::AIR
                }
            });
            t
        };
        assert!(!solve_spawn_points(&slope(1), &r).is_empty()); // 1:4
        assert!(solve_spawn_points(&slope(8), &r).is_empty()); // 2:1
    }

    #[test]
    fn finds_multiple_levels() {
        // A floating slab above the ground: both surfaces get spawns in the same columns.
        let mut t = Terrain::new(400, 300, &MaterialTable::standard());
        t.fill_with(|x, y| {
            if y >= 250 || ((100..300).contains(&x) && (100..120).contains(&y)) {
                m::SOIL
            } else {
                m::AIR
            }
        });
        let pts = solve_spawn_points(&t, &SpawnRules::default());
        assert!(pts.iter().any(|p| p.y == 99));
        assert!(pts.iter().any(|p| p.y == 249 && (120..280).contains(&p.x)));
    }
}
