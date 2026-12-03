//! `wildlands` (#469): every theme makes valid, varied maps without falling back, and the
//! landscape actually has its features.

use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::{materials as m, MaterialTable};

fn params(theme: &str, seed: u64, size: MapSize) -> MapParams {
    MapParams {
        map_type: MapTypeId("wildlands".into()),
        theme: ThemeId(theme.into()),
        size,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::from_ratio(3, 10),
        bridges: 0,
        custom: Default::default(),
    }
}

const THEMES: [&str; 8] = [
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];

#[test]
fn every_theme_makes_valid_maps_without_falling_back() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    for theme in THEMES {
        for seed in 1..=3 {
            let map = generate_map(
                &reg,
                &params(theme, seed, MapSize::Small),
                &mats,
                &Requirements::for_match(4, 4),
            )
            .unwrap_or_else(|e| panic!("{theme} {seed}: {e:?}"));
            assert!(!map.stats.fell_back, "{theme} {seed} fell back");
            assert_eq!(map.stats.map_type.0, "wildlands");
            assert!(map.spawn_points.len() >= 16, "{theme} {seed}");
        }
    }
}

#[test]
fn the_same_request_makes_the_same_map() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let p = params("grassland", 42, MapSize::Small);
    let a = generate_map(&reg, &p, &mats, &Requirements::default()).unwrap();
    let b = generate_map(&reg, &p, &mats, &Requirements::default()).unwrap();
    assert_eq!(a.terrain.state_hash(), b.terrain.state_hash());
    let other = generate_map(
        &reg,
        &params("grassland", 43, MapSize::Small),
        &mats,
        &Requirements::default(),
    )
    .unwrap();
    assert_ne!(a.terrain.state_hash(), other.terrain.state_hash());
}

#[test]
fn the_landscape_has_caves_islands_and_theme_lakes() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let (mut caves, mut anchors, mut lava, mut ice) = (0u32, 0u32, 0u32, 0u32);
    for (theme, seed) in [
        ("grassland", 1),
        ("grassland", 2),
        ("volcanic", 3),
        ("volcanic", 4),
        ("arctic", 5),
        ("arctic", 6),
    ] {
        let map = generate_map(
            &reg,
            &params(theme, seed, MapSize::Medium),
            &mats,
            &Requirements::default(),
        )
        .unwrap();
        let t = &map.terrain;
        let (w, h) = (t.width() as i32, t.height() as i32);
        for x in (0..w).step_by(8) {
            // Air under ground in this column: a cave, tunnel, overhang or arch.
            let top = (0..h).find(|&y| t.is_solid(x, y)).unwrap_or(h);
            if (top + 40..h - 40)
                .any(|y| !t.is_solid(x, y) && t.material_at(x, y) == m::AIR && t.is_solid(x, y - 1))
            {
                caves += 1;
            }
            for y in (0..h).step_by(4) {
                match t.material_at(x, y) {
                    m::BEDROCK => anchors += 1,
                    m::LAVA if theme == "volcanic" => lava += 1,
                    m::ICE if theme == "arctic" => ice += 1,
                    _ => {}
                }
            }
        }
    }
    assert!(caves > 100, "caves {caves}");
    assert!(anchors > 0, "floating islands are anchored");
    assert!(
        lava > 0 || ice > 0,
        "theme lakes or ice: lava {lava} ice {ice}"
    );
}
