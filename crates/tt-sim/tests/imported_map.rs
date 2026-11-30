//! #129: the `imported` map type builds terrain from a content mask (§6.1).

use std::path::Path;
use tt_fixed::Fx;
use tt_mapgen::{MapGenError, Rejection, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
use tt_sim::{Content, World};
use tt_terrain::materials as m;

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root)
        .expect("content")
        .0
        .for_preset("intermediate")
        .expect("scheme")
}

fn params(map: &str, size: MapSize) -> MapParams {
    MapParams {
        map_type: MapTypeId("imported".into()),
        theme: ThemeId("grassland".into()),
        size,
        seed: 3,
        water_level: Fx::from_ratio(1, 2),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: [("map".into(), ParamValue::Text(map.into()))].into(),
    }
}

#[test]
fn shipped_mask_is_copied_pixel_for_pixel() {
    let c = content();
    let asset = &c.maps["twin_peaks"];
    let (w, h) = (asset.mask.width(), asset.mask.height());
    let (world, spawns) = World::generate(
        1,
        &c,
        &params(
            "twin_peaks",
            MapSize::Custom {
                width: w,
                height: h,
            },
        ),
        &Requirements::for_match(4, 4),
    )
    .expect("twin_peaks is playable");
    assert!(spawns.len() >= 16, "{} spawn points", spawns.len());
    let grid = asset.mask.decode();
    let t = &world.terrain;
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            assert_eq!(
                t.material_at(x, y),
                grid[(y as u32 * w + x as u32) as usize]
            );
        }
    }
    // The asset's water level (0.08) wins over the request's (0.5).
    let level = asset.water_level.expect("twin_peaks sets a water level");
    assert!(level > Fx::from_ratio(7, 100) && level < Fx::from_ratio(9, 100));
    let want = Fx::from_int(h as i32) - level * Fx::from_int(h as i32);
    assert!(want < Fx::from_int(h as i32 - 60));
    assert_eq!(t.water_level, want);
    // The seed does not matter: the map is authored.
    let (again, _) = World::generate(
        1,
        &c,
        &MapParams {
            seed: 99,
            ..params(
                "twin_peaks",
                MapSize::Custom {
                    width: w,
                    height: h,
                },
            )
        },
        &Requirements::for_match(4, 4),
    )
    .expect("playable");
    assert_eq!(again.terrain.state_hash(), t.state_hash());
    assert!(spawns.iter().all(|p| t.material_at(p.x, p.y + 1) != m::AIR));
}

#[test]
fn other_sizes_scale_the_mask() {
    let (world, _) = World::generate(
        1,
        &content(),
        &params("twin_peaks", MapSize::Large),
        &Requirements::for_match(2, 4),
    )
    .expect("playable when scaled");
    assert_eq!(
        (world.terrain.width(), world.terrain.height()),
        MapSize::Large.dims()
    );
}

#[test]
fn unknown_map_and_unplayable_mask_are_errors_not_fallbacks() {
    let c = content();
    let req = Requirements::for_match(2, 4);
    assert_eq!(
        World::generate(1, &c, &params("nope", MapSize::Small), &req).err(),
        Some(MapGenError::UnknownMap("nope".into()))
    );
    // More worms than the map has room for: the validation error, after one attempt.
    match World::generate(
        1,
        &c,
        &params("twin_peaks", MapSize::Small),
        &Requirements::for_match(8, 40),
    ) {
        Err(MapGenError::Unplayable {
            attempts: 1,
            last: Rejection::TooFewSpawnPoints { .. },
        }) => {}
        other => panic!("{:?}", other.map(|_| ())),
    }
}
