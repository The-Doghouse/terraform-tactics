//! #37/#38/#39: the non-classic generators produce valid maps without falling back, across
//! sizes and seeds, deterministically. (The full 200-seed sweep is #40.)

use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::MaterialTable;

const TYPES: [&str; 9] = [
    "ice_shelf",
    "volcano",
    "multi_island",
    "cavern",
    "tunnels",
    "floating_platforms",
    "sky_arena",
    "canyon",
    "maze",
];

fn params(map_type: &str, size: MapSize, seed: u64) -> MapParams {
    MapParams {
        map_type: MapTypeId(map_type.into()),
        theme: ThemeId("grassland".into()),
        size,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    }
}

#[test]
fn new_generators_produce_playable_maps() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let req = Requirements::for_match(2, 4);
    for ty in TYPES {
        let mut fell_back = 0;
        for size in [MapSize::Small, MapSize::Medium, MapSize::Large] {
            for seed in 0..12 {
                let m = generate_map(&reg, &params(ty, size, seed), &mats, &req)
                    .unwrap_or_else(|e| panic!("{ty} {size:?} seed {seed}: {e:?}"));
                if m.stats.fell_back {
                    fell_back += 1;
                } else {
                    assert_eq!(m.stats.map_type.0, ty);
                    assert!(m.spawn_points.len() >= 8);
                }
            }
        }
        assert_eq!(
            fell_back, 0,
            "{ty}: fell back to classic_hills {fell_back} times"
        );
    }
}

#[test]
fn new_generators_are_deterministic() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let req = Requirements::for_match(2, 4);
    for ty in TYPES {
        let a = generate_map(&reg, &params(ty, MapSize::Small, 7), &mats, &req).expect("a");
        let b = generate_map(&reg, &params(ty, MapSize::Small, 7), &mats, &req).expect("b");
        assert_eq!(a.terrain.state_hash(), b.terrain.state_hash(), "{ty}");
        assert_eq!(a.spawn_points, b.spawn_points);
    }
}

#[test]
fn multi_island_tops_have_room_for_a_4x4_match() {
    // #193: rounded peaks left 16–22 spawn candidates for 16 worms on Small, so worms could
    // not be spread out; flat-topped islands give about 3× the worms.
    for seed in 1..=10u64 {
        let map = generate_map(
            &Registry::standard(),
            &params("multi_island", MapSize::Small, seed),
            &MaterialTable::standard(),
            &Requirements::for_match(4, 4),
        )
        .expect("map");
        assert_eq!(map.stats.attempts, 1, "seed {seed}: no retry needed");
        assert!(
            map.spawn_points.len() >= 40,
            "seed {seed}: {} candidates",
            map.spawn_points.len()
        );
    }
}
