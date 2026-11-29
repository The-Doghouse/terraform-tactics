//! Golden projectile scenario (CLAUDE.md §17): bazookas and grenades fired across a generated
//! map with worms on it — flight, bounces, fuses, craters, island detachment, damage and
//! knockback. The final checksum is pinned.
//!
//! If this fails after an **intentional** sim change: bump `SIM_VERSION`, update `GOLDEN`, and
//! explain why in the PR (CLAUDE.md §19). Replay fixtures with firing arrive with weapons (#20).

use std::path::Path;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{MapParams, MapSize, MapTypeId, SimEvent, TeamId, ThemeId, TickInput};
use tt_sim::{Content, MapRequirements, World};

const GOLDEN: u128 = 0x2186_a1bc_63f8_2fa4_1229_a663_2b5f_9f44;

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root).expect("content").0
}

fn run() -> (World, Vec<SimEvent>) {
    let c = content();
    let map = MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 21,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (mut w, spawns) =
        World::generate(21, &c, &map, &MapRequirements::for_match(2, 4)).expect("map");
    for (i, at) in spawns.iter().take(8).enumerate() {
        w.spawn_worm(TeamId((i % 2) as u8), *at, Fx::from_int(100));
    }
    let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
    let grenade = c.weapons.id_of("grenade").expect("grenade");
    let mut events = Vec::new();
    for t in 0..1500u64 {
        if t % 60 == 0 && t < 1200 {
            let k = (t / 60) as i32;
            let (weapon, fuse) = if k % 3 == 2 {
                (grenade, Some(90 + 10 * k as u32))
            } else {
                (bazooka, None)
            };
            let x = 150 + (k * 97) % 1700;
            let dir = if k % 2 == 0 { 1 } else { -1 };
            w.spawn_projectile(
                &c,
                weapon,
                Vec2Fx::from_ints(x, 150),
                Vec2Fx::new(Fx::from_int(3 * dir), Fx::from_ratio(-(k % 4) as i64, 1)),
                None,
                fuse,
            );
        }
        w.step(&TickInput::empty(t, 0), &c);
        events.extend(w.events.drain());
    }
    (w, events)
}

#[test]
fn projectile_scenario_is_deterministic_and_does_things() {
    let (a, ev) = run();
    let (b, _) = run();
    assert_eq!(a.checksum(), b.checksum());
    assert_eq!(a.diagnostics.saturations, 0);
    assert!(a.projectiles.is_empty(), "everything resolved");
    let count = |f: fn(&SimEvent) -> bool| ev.iter().filter(|e| f(e)).count();
    assert!(count(|e| matches!(e, SimEvent::Explosion { .. })) >= 15);
    assert!(count(|e| matches!(e, SimEvent::Bounced { .. })) >= 3);
    assert!(
        count(|e| matches!(e, SimEvent::Damaged { .. })) >= 1,
        "someone got hit"
    );
}

#[test]
fn golden_checksum() {
    let c = run().0.checksum();
    assert_eq!(c, GOLDEN, "projectile scenario changed: got {c:#034x}");
}
