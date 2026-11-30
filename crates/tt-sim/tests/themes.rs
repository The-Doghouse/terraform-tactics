//! #41: theme and map type are independent axes (§6.4). Every theme works with every map
//! type, and the theme never changes the terrain: it is presentation plus the weather bias.

use std::path::Path;
use tt_content::theme::SHIPPED;
use tt_fixed::Fx;
use tt_mapgen::{Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
use tt_sim::World;

#[test]
fn every_theme_works_with_every_map_type() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    let content = tt_content::load::load_dir(&root)
        .expect("content")
        .0
        .for_preset("intermediate")
        .expect("scheme");
    let req = Requirements::for_match(2, 4);
    for gen in Registry::standard().iter() {
        let mut terrain_hash = None;
        for theme in SHIPPED {
            let map = MapParams {
                map_type: MapTypeId(gen.id().into()),
                theme: ThemeId(theme.into()),
                size: MapSize::Small,
                seed: 11,
                water_level: Fx::from_ratio(1, 10),
                cavern: false,
                object_density: Fx::ZERO,
                bridges: 0,
                custom: if gen.id() == tt_mapgen::imported::ID {
                    [("map".into(), ParamValue::Text("twin_peaks".into()))].into()
                } else {
                    Default::default()
                },
            };
            let (world, spawns) = World::generate(5, &content, &map, &req)
                .unwrap_or_else(|e| panic!("{} × {theme}: {e:?}", gen.id()));
            assert!(spawns.len() >= 8, "{} × {theme}", gen.id());
            let h = world.terrain.state_hash();
            assert_eq!(
                *terrain_hash.get_or_insert(h),
                h,
                "{} × {theme}: the theme changed the terrain",
                gen.id()
            );
            assert!(content.themes.contains_key(theme));
        }
    }
}
