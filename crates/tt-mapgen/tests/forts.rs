//! Forts (#530): two fortresses across the strait, each with its rooms registered as a
//! structure, spawns on both sides, and the map split into two sides for the teams.

use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::MaterialTable;

fn params(theme: &str, size: MapSize, seed: u64) -> MapParams {
    MapParams {
        map_type: MapTypeId("forts".into()),
        theme: ThemeId(theme.into()),
        size,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::from_ratio(15, 100),
        bridges: 0,
        custom: Default::default(),
    }
}

#[test]
fn two_forts_face_each_other_with_moles_on_both_sides() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    for (theme, size) in [
        ("grassland", MapSize::Small),
        ("arctic", MapSize::Medium),
        ("urban", MapSize::Large),
        ("desert", MapSize::Medium),
    ] {
        for seed in 1..=3 {
            let map = generate_map(
                &reg,
                &params(theme, size, seed),
                &mats,
                &Requirements::for_match(2, 4),
            )
            .unwrap();
            assert!(!map.stats.fell_back, "{theme} {seed}: no fallback");
            assert_eq!(map.sides, 2);
            let w = map.terrain.width() as i32;
            assert_eq!(map.structures.len(), 2, "{theme} {seed}");
            let (l, r) = (&map.structures[0], &map.structures[1]);
            assert!(l.bounds.max.x < w / 2 && r.bounds.min.x > w / 2);
            for s in &map.structures {
                assert_eq!(s.rooms.len(), 3, "a hall and two towers");
                assert_eq!(s.wall, tt_mapgen::forts::wall_material(theme));
                // Moles can start inside: every room has standable spawns.
                for room in &s.rooms {
                    let inside = map
                        .spawn_points
                        .iter()
                        .filter(|p| room.contains(**p, 0))
                        .count();
                    assert!(
                        inside >= 2,
                        "{theme} {seed}: room {room:?} has {inside} spawns"
                    );
                }
            }
            // Enough on each side for four moles a team.
            let left = map.spawn_points.iter().filter(|p| p.x < w / 2).count();
            let right = map.spawn_points.len() - left;
            assert!(left >= 4 && right >= 4, "{theme} {seed}: {left} | {right}");
            // The strait is open sea: no ground across the middle above the water.
            let water = map.terrain.water_level.floor_int() as i32;
            assert!((0..water).all(|y| !map.terrain.is_solid(w / 2, y)));
        }
    }
}
