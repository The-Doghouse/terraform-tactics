//! Time `ReachField::new` for every map type at Medium, Large and Huge (seed 1).
//!
//! `cargo run --release -p tt-mapgen --example reach_cost`
//!
//! The crate drop builds a field whenever a crate drops (#131), so this is a turn-boundary
//! cost on every peer.
use std::time::Instant;
use tt_fixed::Fx;
use tt_mapgen::{generate_map, ReachField, ReachRules, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::MaterialTable;
fn main() {
    let reg = Registry::standard();
    for size in [MapSize::Medium, MapSize::Large, MapSize::Huge] {
        for g in reg.iter() {
            let p = MapParams {
                map_type: MapTypeId(g.id().into()),
                theme: ThemeId("grassland".into()),
                size,
                seed: 1,
                water_level: Fx::from_ratio(1, 10),
                cavern: false,
                object_density: Fx::ZERO,
                bridges: 0,
                custom: Default::default(),
            };
            let Ok(m) = generate_map(
                &reg,
                &p,
                &MaterialTable::standard(),
                &Requirements::default(),
            ) else {
                continue;
            };
            let t0 = Instant::now();
            let mut n = 0;
            for _ in 0..5 {
                n = ReachField::new(&m.terrain, &ReachRules::default()).node_count();
            }
            println!(
                "{:?}\t{}\t{:.1} ms\t{} nodes",
                size,
                g.id(),
                t0.elapsed().as_secs_f64() * 1000.0 / 5.0,
                n
            );
        }
    }
}
