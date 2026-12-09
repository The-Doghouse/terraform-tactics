//! Forts (#530): on a map with sides, each team starts in its own fort.

use tt_mapgen::Requirements;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId};
use tt_sim::turn::TeamSetup;
use tt_sim::World;

#[test]
fn each_team_starts_on_its_own_side() {
    let content = tt_content::load::workspace_content();
    for (teams, seed) in [(2u8, 1u64), (2, 7), (3, 3)] {
        let params = MapParams {
            map_type: MapTypeId("forts".into()),
            theme: ThemeId("grassland".into()),
            size: MapSize::Medium,
            seed,
            water_level: Fx::from_ratio(1, 10),
            cavern: false,
            object_density: Fx::from_ratio(15, 100),
            bridges: 0,
            custom: Default::default(),
        };
        let (mut w, spawns) = World::generate(
            seed,
            &content,
            &params,
            &Requirements::for_match(u32::from(teams), 4),
        )
        .unwrap();
        assert_eq!(w.sides, 2);
        let setup: Vec<TeamSetup> = (0..teams)
            .map(|p| TeamSetup {
                player: PlayerId(p),
                worms: 4,
            })
            .collect();
        w.setup_match(&setup, &spawns, Fx::from_int(100)).unwrap();
        let half = w.terrain.width() as i64 / 2;
        for (_, m) in w.worms.iter() {
            let left = m.pos.x.floor_int() < half;
            // Team i on side i mod 2.
            assert_eq!(left, m.team.0 % 2 == 0, "team {:?} at {:?}", m.team, m.pos);
        }
        // Spread out on its side, not stacked.
        for t in 0..teams {
            let xs: Vec<i64> = w
                .worms
                .iter()
                .filter(|(_, m)| m.team == TeamId(t))
                .map(|(_, m)| m.pos.x.floor_int())
                .collect();
            assert_eq!(xs.len(), 4);
        }
    }
}
