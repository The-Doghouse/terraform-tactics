//! Set pieces (#696): every kind turns up across ordinary maps, and none strands a spawn.

use tt_fixed::Fx;
use tt_mapgen::setpieces::SetPieceKind;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::{materials as m, MaterialTable};

fn params(theme: &str, seed: u64) -> MapParams {
    MapParams {
        map_type: MapTypeId("wildlands".into()),
        theme: ThemeId(theme.into()),
        size: MapSize::Medium,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::from_ratio(15, 100),
        bridges: 0,
        custom: Default::default(),
    }
}

#[test]
fn every_set_piece_turns_up_and_holds() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let (mut boulders, mut dams, mut dumps) = (0, 0, 0);
    let themes = [
        "grassland",
        "desert",
        "arctic",
        "urban",
        "jungle",
        "volcanic",
    ];
    for (i, theme) in themes.iter().enumerate() {
        for seed in 1..=4u64 {
            let map = generate_map(
                &reg,
                &params(theme, seed + 10 * i as u64),
                &mats,
                &Requirements::for_match(4, 4),
            )
            .unwrap();
            let t = &map.terrain;
            for p in &map.set_pieces {
                match p.kind {
                    SetPieceKind::Boulder => {
                        boulders += 1;
                        assert_eq!(t.material_at(p.at.x, p.at.y), m::ROCK, "{theme} {seed}");
                    }
                    SetPieceKind::Dam => dams += 1,
                    SetPieceKind::AmmoDump => dumps += 1,
                }
            }
            assert_eq!(map.barrel_points.len() % 6, 0);
            // No spawn point under water or inside rock.
            for s in &map.spawn_points {
                assert!(
                    !t.is_solid(s.x, s.y - 6),
                    "{theme} {seed}: spawn in ground at {s:?} ({:?}); pieces {:?}",
                    t.material_at(s.x, s.y - 6),
                    map.set_pieces
                );
                assert_ne!(
                    t.material_at(s.x, s.y - 3),
                    m::WATER,
                    "{theme} {seed}: spawn in a reservoir"
                );
            }
        }
    }
    eprintln!("boulders {boulders} dams {dams} dumps {dumps} over 24 maps");
    assert!(boulders >= 6, "boulders {boulders}");
    assert!(dams >= 4, "dams {dams}");
    assert!(dumps >= 8, "dumps {dumps}");
}
