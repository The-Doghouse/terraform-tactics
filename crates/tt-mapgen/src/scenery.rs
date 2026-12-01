//! Destructible scenery (§9.3, #367): small theme props (signposts, boulders, cacti, ice
//! spires, snowmen, junk crates, ruined walls, crystals) stamped into the terrain as
//! ordinary destructible material, so blasts carve them like any ground.
//!
//! Props stand on surfaces open to the sky (never in caves or tunnels, where they could
//! close a passage), away from object points. Like objects, each prop **removes the spawn
//! points within [`SPAWN_CLEARANCE`]** of it, so no worm starts inside or against one, but a
//! prop is skipped if that would leave fewer than the match needs. They are at most
//! [`PROP_HEIGHT`] px tall and [`PROP_HALF_WIDTH`] px either side of their base: low enough
//! that a worm can jump onto and over any of them (§6.3's jump reach is about 26 px), so
//! they never cut the map's reachability. They fill only air, so ground is never replaced.
//! The count follows `object_density`, and the choice is a pure function of the terrain,
//! the theme and a stream of the seed.

use crate::spawn::{solve_spawn_points, SpawnRules};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId};
use tt_terrain::{materials as m, Terrain};

/// Domain of the scenery stream (forked from `Pcg64::from_seed(params.seed)`).
pub const SCENERY_DOMAIN: u64 = 0x7363_656e_6572_7921; // "scenery!"

/// Tallest prop, px.
pub const PROP_HEIGHT: i32 = 22;
/// Widest prop's reach either side of its base, px.
pub const PROP_HALF_WIDTH: i32 = 7;
/// Spawn points this close to a prop are removed, px (prop half-width + worm + margin).
pub const SPAWN_CLEARANCE: i64 = 24;
/// ...and this far from object points (mines, barrels), px.
pub const OBJECT_CLEARANCE: i64 = 32;
/// At `object_density` 1, one prop per this many px of map width (the default 0.3 gives
/// about one per 270 px).
const WIDTH_PER_PROP: i32 = 80;

/// A prop's shape: the pixels (offsets from its base, the air pixel just above the ground;
/// `dy <= 0` is up) it fills, and with what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    /// A girder post with a sign board.
    Signpost,
    /// A rounded rock.
    Boulder,
    /// A saguaro: trunk and two arms.
    Cactus,
    /// A tapering ice spike.
    IceSpire,
    /// Two stacked snowballs.
    Snowman,
    /// A tapering rock spike.
    RockSpire,
    /// A concrete block.
    JunkCrate,
    /// A broken concrete wall with a jagged top.
    Ruins,
    /// Two ice shards leaning apart.
    Crystal,
}

impl Prop {
    /// The props a theme uses (§6.4 theme ids); unknown themes get boulders.
    pub fn for_theme(theme: &str) -> &'static [Prop] {
        use Prop::*;
        match theme {
            "grassland" => &[Signpost, Boulder],
            "desert" => &[Cactus, Boulder],
            "arctic" => &[IceSpire, Snowman],
            "volcanic" => &[RockSpire, Boulder],
            "urban" => &[JunkCrate, Ruins],
            "jungle" => &[Boulder, Signpost],
            "alien" => &[Crystal, RockSpire],
            "underwater" => &[RockSpire, Boulder],
            _ => &[Boulder],
        }
    }

    /// Material at offset `(dx, dy)` from the base, if the prop fills it.
    pub fn pixel(self, dx: i32, dy: i32) -> Option<MaterialId> {
        let up = -dy; // 0 = the base row, growing upwards
        if !(0..PROP_HEIGHT).contains(&up) || dx.abs() > PROP_HALF_WIDTH {
            return None;
        }
        let ellipse = |cx: i32, cy: i32, rx: i32, ry: i32| {
            let (x, y) = ((dx - cx) as i64, (up - cy) as i64);
            x * x * (ry * ry) as i64 + y * y * (rx * rx) as i64 <= (rx * rx * ry * ry) as i64
        };
        let spike = |height: i32, half: i32, off: i32| {
            up < height && (dx - off).abs() * height <= half * (height - up)
        };
        let filled = match self {
            Prop::Signpost => {
                (dx.abs() <= 1 && up < 18) || (dx.abs() <= 6 && (13..18).contains(&up))
            }
            Prop::Boulder => ellipse(0, 4, 6, 5),
            Prop::Cactus => {
                let trunk = (-2..=1).contains(&dx) && up < 20;
                let left = ((-6..=-3).contains(&dx) && (8..=10).contains(&up))
                    || ((-6..=-5).contains(&dx) && (8..=15).contains(&up));
                let right = ((2..=5).contains(&dx) && (11..=13).contains(&up))
                    || ((4..=5).contains(&dx) && (11..=17).contains(&up));
                trunk || left || right
            }
            Prop::IceSpire => spike(PROP_HEIGHT, 5, 0),
            Prop::Snowman => ellipse(0, 4, 5, 5) || ellipse(0, 12, 3, 4),
            Prop::RockSpire => spike(20, 6, 0) && !(up > 12 && dx == 1),
            Prop::JunkCrate => dx.abs() <= 6 && up < 12,
            Prop::Ruins => dx.abs() <= 7 && up < 9 + (dx * 5).rem_euclid(7),
            Prop::Crystal => spike(PROP_HEIGHT, 3, -3) || spike(16, 3, 3),
        };
        if !filled {
            return None;
        }
        Some(match self {
            Prop::Signpost => m::GIRDER,
            Prop::Boulder | Prop::RockSpire => m::ROCK,
            Prop::Cactus => m::SOIL,
            Prop::IceSpire | Prop::Crystal => m::ICE,
            Prop::Snowman => m::SNOW,
            Prop::JunkCrate | Prop::Ruins => m::CONCRETE,
        })
    }
}

/// Whether column `x` is air from the top of the map down to `y` (above the prop's top;
/// the spawn rules' headroom already keeps the air below it clear).
fn open_sky(t: &Terrain, x: i32, y: i32) -> bool {
    (0..y).all(|yy| t.material_at(x, yy) == MaterialId::AIR)
}

/// Stamp scenery for `theme` into `t`, at most `density × width / 80` props (rounded down),
/// clear of `objects`. Spawn points near a prop are removed from `spawns`, keeping at least
/// `min_spawns`. Returns the bases used, sorted by `(x, y)`.
pub fn place_scenery(
    t: &mut Terrain,
    theme: &str,
    density: Fx,
    seed: u64,
    spawns: &mut Vec<IVec2>,
    objects: &[IVec2],
    min_spawns: usize,
) -> Vec<IVec2> {
    if density <= Fx::ZERO {
        return Vec::new();
    }
    let want = (density.min(Fx::ONE) * (t.width() as i32 / WIDTH_PER_PROP)).floor_int() as usize;
    if want == 0 {
        return Vec::new();
    }
    let rules = SpawnRules {
        headroom: PROP_HEIGHT as u32 + 4,
        half_width: PROP_HALF_WIDTH as u32,
        spacing: 48,
        ..SpawnRules::default()
    };
    let far = |p: &IVec2, from: &[IVec2], d: i64| {
        from.iter().all(|s| {
            let (dx, dy) = ((p.x - s.x) as i64, (p.y - s.y) as i64);
            dx * dx + dy * dy >= d * d
        })
    };
    let raw = solve_spawn_points(t, &rules);
    let mut cands: Vec<IVec2> = raw
        .into_iter()
        .filter(|p| {
            [p.x - PROP_HALF_WIDTH, p.x, p.x + PROP_HALF_WIDTH]
                .iter()
                .all(|&x| open_sky(t, x, p.y - PROP_HEIGHT))
                && far(p, objects, OBJECT_CLEARANCE)
        })
        .collect();
    let mut rng = tt_rng::Pcg64::from_seed(seed).stream(SCENERY_DOMAIN);
    // Partial Fisher-Yates: the first `want` entries are a uniform sample.
    let n = want.min(cands.len());
    for i in 0..n {
        let j = i + rng.below((cands.len() - i) as u64) as usize;
        cands.swap(i, j);
    }
    cands.truncate(n);
    let near = |p: &IVec2, s: &IVec2| !far(p, core::slice::from_ref(s), SPAWN_CLEARANCE);
    cands.retain(|p| {
        let crowded = spawns.iter().filter(|s| near(p, s)).count();
        let keep = spawns.len() - crowded >= min_spawns;
        if keep {
            spawns.retain(|s| !near(p, s));
        }
        keep
    });
    cands.sort_by_key(|p| (p.x, p.y));
    let kinds = Prop::for_theme(theme);
    for p in &cands {
        let prop = kinds[rng.below(kinds.len() as u64) as usize];
        for dy in -(PROP_HEIGHT - 1)..=0 {
            for dx in -PROP_HALF_WIDTH..=PROP_HALF_WIDTH {
                let (x, y) = (p.x + dx, p.y + dy);
                if let Some(mat) = prop.pixel(dx, dy) {
                    if t.material_at(x, y) == MaterialId::AIR {
                        t.set(x, y, mat);
                    }
                }
            }
        }
    }
    cands
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_terrain::MaterialTable;

    fn flat() -> Terrain {
        let mut t = Terrain::new(1024, 256, &MaterialTable::standard());
        t.fill_with(|_, y| if y >= 200 { m::SOIL } else { m::AIR });
        t.water_level = Fx::from_int(250);
        t
    }

    #[test]
    fn every_prop_fits_its_box_and_stands_on_its_base() {
        for theme in [
            "grassland",
            "desert",
            "arctic",
            "volcanic",
            "urban",
            "jungle",
            "alien",
            "underwater",
            "nowhere",
        ] {
            for &prop in Prop::for_theme(theme) {
                let px: Vec<(i32, i32)> = (-PROP_HEIGHT..=2)
                    .flat_map(|dy| (-10..=10).map(move |dx| (dx, dy)))
                    .filter(|&(dx, dy)| prop.pixel(dx, dy).is_some())
                    .collect();
                assert!(px.len() > 30, "{prop:?} is visible");
                assert!(px
                    .iter()
                    .all(|&(dx, dy)| dx.abs() <= PROP_HALF_WIDTH && dy <= 0 && -dy < PROP_HEIGHT));
                assert!(
                    px.iter().any(|&(_, dy)| dy == 0),
                    "{prop:?} touches the ground"
                );
            }
        }
    }

    #[test]
    fn scenery_follows_density_avoids_spawns_and_is_deterministic() {
        let all = crate::solve_spawn_points(&flat(), &SpawnRules::default());
        let mut spawns = all.clone();
        let mut a = flat();
        let placed = place_scenery(&mut a, "urban", Fx::ONE, 7, &mut spawns, &[], 8);
        assert!(placed.len() >= 10, "{}", placed.len());
        assert!(spawns.len() >= 8 && spawns.len() < all.len());
        // No spawn point is left next to a prop.
        for p in &placed {
            assert!(spawns
                .iter()
                .all(|s| (s.x - p.x).abs() >= SPAWN_CLEARANCE as i32));
        }
        // A match that needs every spawn point gets no props.
        let mut every = all.clone();
        let n = every.len();
        assert!(place_scenery(&mut flat(), "urban", Fx::ONE, 7, &mut every, &[], n).is_empty());
        // Concrete now stands above the old surface at every prop.
        for p in &placed {
            assert!((0..PROP_HEIGHT).any(|u| a.material_at(p.x, p.y - u) == m::CONCRETE));
        }
        let mut b = flat();
        let again = place_scenery(&mut b, "urban", Fx::ONE, 7, &mut all.clone(), &[], 8);
        assert_eq!(again, placed);
        assert_eq!(a.state_hash(), b.state_hash());
        let mut c = flat();
        assert!(place_scenery(&mut c, "urban", Fx::ZERO, 7, &mut all.clone(), &[], 8).is_empty());
        assert_eq!(c.state_hash(), flat().state_hash(), "density 0: untouched");
    }

    #[test]
    fn scenery_never_goes_under_a_roof() {
        // A cave: ground at 200 under a roof at 150. No sky, no props.
        let mut t = flat();
        for x in 0..1024 {
            for y in 100..150 {
                t.set(x, y, m::ROCK);
            }
        }
        let before = t.state_hash();
        // The roof's top (y 99) is open sky, so props go there and only there.
        let placed = place_scenery(&mut t, "volcanic", Fx::ONE, 3, &mut Vec::new(), &[], 0);
        assert!(!placed.is_empty());
        assert!(placed.iter().all(|p| p.y == 99), "{placed:?}");
        assert_ne!(t.state_hash(), before);
    }
}
