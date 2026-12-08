//! Golden worm-movement scenario (CLAUDE.md §17): a generated map, eight worms, one of them
//! driven through walking, careful steps, jumps, a high jump and a back-jump, plus a crater
//! dug under another worm. The final checksum is pinned.
//!
//! If this fails after an **intentional** sim change: bump `SIM_VERSION`, update `GOLDEN`, and
//! explain why in the PR (CLAUDE.md §19). Replay fixtures with worms arrive once match setup
//! can spawn teams (#18/#26).

use tt_fixed::Fx;
use tt_proto::{
    Buttons, Command, IVec2, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, TeamId, ThemeId,
    TickInput,
};
use tt_sim::worm::MovementMode;
use tt_sim::{ActiveWorm, Content, MapRequirements, World};

const GOLDEN: u128 = 0x0210_c04c_030d_bd2b_27e6_54ed_44ba_0b1e;

fn world() -> World {
    let map = MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 7,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (mut w, spawns) = World::generate(
        7,
        &Content::default(),
        &map,
        &MapRequirements::for_match(2, 4),
    )
    .expect("map");
    w.rules.debug_input = true;
    for (i, at) in spawns.iter().take(8).enumerate() {
        w.spawn_worm(TeamId((i % 2) as u8), *at, Fx::from_int(100));
    }
    w
}

fn script(tick: u64, target: IVec2) -> TickInput {
    let mut t = TickInput::empty(tick, 2);
    let b = match tick {
        60..=180 => Buttons::RIGHT,
        181..=240 => Buttons::LEFT | Buttons::FINE,
        250 | 330 | 334 => Buttons::JUMP, // jump; later jump + a second press while crouching = high jump
        420 => Buttons::BACK_JUMP,
        500..=700 => Buttons::LEFT,
        _ => Buttons::empty(),
    };
    t.players[0] = PlayerInput {
        buttons: b,
        command: (tick == 300).then_some(Command::DebugCarve {
            at: target,
            radius: 30,
        }),
    };
    t
}

fn run() -> World {
    let mut w = world();
    let ids: Vec<_> = w.worms.iter().map(|(id, _)| id).collect();
    w.active = Some(ActiveWorm {
        player: PlayerId(0),
        worm: ids[0],
    });
    // Dig under the second worm mid-scenario.
    let second = w.worms.get(ids[1]).expect("worm").pos;
    let target = IVec2::new(second.x.floor_int() as i32, second.y.floor_int() as i32 + 8);
    for t in 0..900 {
        w.step(&script(t, target), &Content::default());
    }
    w
}

#[test]
fn worm_scenario_is_deterministic_and_settles() {
    let (a, b) = (run(), run());
    assert_eq!(a.checksum(), b.checksum());
    assert_eq!(a.diagnostics.saturations, 0);
    for (id, worm) in a.worms.iter() {
        assert!(
            matches!(worm.motion.mode, MovementMode::Walk | MovementMode::Dead),
            "{id:?} still {:?}",
            worm.motion.mode
        );
    }
    let ids: Vec<_> = a.worms.iter().map(|(id, _)| id).collect();
    let fresh = world();
    let moved =
        |i: usize| a.worms.get(ids[i]).expect("w").pos != fresh.worms.get(ids[i]).expect("w").pos;
    assert!(moved(0), "the driven worm moved");
    assert!(moved(1), "the undermined worm fell");
}

#[test]
fn golden_checksum() {
    let c = run().checksum();
    assert_eq!(c, GOLDEN, "worm scenario changed: got {c:#034x}");
}
