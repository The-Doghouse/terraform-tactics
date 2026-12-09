//! #145: tiers 4–5 use movement tools: a jetpack to reach spots walking can't, and a
//! teleport when nothing can be hit from where the worm stands.

use std::path::Path;
use tt_ai::player::ToolMove;
use tt_ai::{moves, AiPlayer, Profile};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, PlayerId, PlayerInput, TickInput, WormId};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::worm::MovementMode;
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn content() -> Content {
    tt_content::load::workspace_content()
        .for_preset("intermediate")
        .expect("scheme")
}

/// Two teams of one worm on `t`; the active worm is moved to `me` and the other to `them`
/// (feet positions). Past the tools' delay, in Aim.
fn duel(c: &Content, mut t: Terrain, me: IVec2, them: IVec2) -> (World, WormId) {
    t.water_level = Fx::from_int(t.height() as i32 - 8);
    t.finish_tick();
    let mut w = World::with_terrain(3, c, t);
    let teams = [
        TeamSetup {
            player: PlayerId(0),
            worms: 1,
        },
        TeamSetup {
            player: PlayerId(1),
            worms: 1,
        },
    ];
    w.setup_match(&teams, &[me, them], Fx::from_int(100))
        .expect("setup");
    // No leader cards: their health multiples and passives aren't what's tested.
    for t in &mut w.teams {
        if let Some(l) = t.leader.take() {
            if let Some(x) = w.worms.get_mut(l.worm) {
                x.health = Fx::from_int(100);
            }
        }
    }
    while w.turn.phase != TurnPhase::Aim {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
    }
    w.turn.turn_number = 20;
    let a = w.active.expect("active").worm;
    let r = w.rules.movement.radius;
    let ids: Vec<WormId> = w.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let feet = if id == a { me } else { them };
        if let Some(x) = w.worms.get_mut(id) {
            x.pos = Vec2Fx::new(
                Fx::from_int(feet.x) + Fx::HALF,
                Fx::from_int(feet.y + 1) - r,
            );
        }
    }
    // Let them settle onto their feet.
    for _ in 0..30 {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
        w.events.drain().for_each(drop);
    }
    (w, a)
}

/// Ground at y = 400, with a 100 px rock cliff (top at y = 300) from x = 300 to 700.
fn cliff() -> Terrain {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        let top = if (300..700).contains(&x) { 300 } else { 400 };
        for y in top..512 {
            t.set(x, y, m::ROCK);
        }
    }
    t
}

#[test]
fn a_jetpack_flight_is_found_with_the_forward_model_and_lands_on_the_cliff() {
    let c = content();
    let (w, me) = duel(&c, cliff(), IVec2::new(200, 399), IVec2::new(900, 399));
    let player = w.active.expect("a").player;
    let team = w.worms.get(me).expect("w").team;
    let jet = moves::jetpack(&w, &c, team).expect("a jetpack");
    let spot = moves::stand_at(&w, 360, 200, 450).expect("cliff top");
    let mut spent = 0;
    let steps = moves::jet_plan(&w, &c, player, 2, me, jet, spot, &mut spent, 6_000)
        .expect("a flight up the cliff");
    assert!(spent > 0 && spent <= 6_000 + 420);
    // Play it for real, with an input delay of 3 ticks, as in a match.
    let mut sim = w.clone();
    let mut exec = tt_ai::shot::Executor::new(steps);
    let mut queue = std::collections::VecDeque::from(vec![PlayerInput::EMPTY; 3]);
    let mut flew = false;
    for _ in 0..600 {
        queue.push_back(if exec.is_done() {
            PlayerInput::EMPTY
        } else {
            exec.next(&sim, me)
        });
        let mut input = TickInput::empty(sim.tick, 2);
        input.players[player.0 as usize] = queue.pop_front().expect("q");
        sim.step(&input, &c);
        sim.events.drain().for_each(drop);
        let wm = sim.worms.get(me).expect("w");
        flew |= wm.motion.mode == MovementMode::Jetpack;
        if flew && exec.is_done() && wm.motion.mode == MovementMode::Walk {
            break;
        }
    }
    let wm = sim.worms.get(me).expect("w");
    assert!(flew, "it flew");
    assert_eq!(wm.motion.mode, MovementMode::Walk, "landed");
    assert!(
        wm.pos.y < Fx::from_int(300),
        "on top of the cliff: {:?}",
        wm.pos
    );
    assert!(
        (wm.pos.x - spot.x).abs() < Fx::from_int(30),
        "near the spot: {:?}",
        wm.pos
    );
    assert_eq!(wm.health, Fx::from_int(100), "unhurt");
}

#[test]
fn sealed_in_rock_it_teleports_out_and_lower_tiers_never_use_tools() {
    // Cursor strikes reach the enemy from anywhere, and the AI rightly prefers them; so
    // take them away (ammo 0) for a worm that truly can hurt nobody from where it is.
    let base =
        tt_content::load::load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"))
            .expect("content")
            .0;
    let mut s = base.schemes["intermediate"].clone();
    for (_, w) in base.weapons.iter() {
        let strike = w.aim == tt_content::weapon::AimMode::FreeCursor
            && !w
                .effects
                .iter()
                .any(|e| matches!(e, tt_content::weapon::EffectSpec::Teleport))
            && !w.tags.contains(&tt_content::weapon::Tag::Fragment);
        if strike {
            s.weapons.insert(
                w.id.clone(),
                tt_content::scheme::WeaponOverride {
                    ammo: Some(tt_content::weapon::Ammo::Limited(0)),
                    ..Default::default()
                },
            );
        }
    }
    let c = base.for_match(&s, None).expect("scheme");
    // Solid rock from y = 250 down, with a sealed pocket at (150, 400); open ground at
    // the top for the enemy.
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 250..512 {
            let dx = x - 150;
            let dy = y - 395;
            if dx * dx + dy * dy > 12 * 12 {
                t.set(x, y, m::ROCK);
            }
        }
    }
    let (w, me) = duel(&c, t, IVec2::new(150, 405), IVec2::new(800, 249));
    let player = w.active.expect("a").player;
    let mut ai = AiPlayer::new(Profile::for_difficulty(5), 1);
    match ai.tool_move(&w, &c, player, 2, me) {
        Some(ToolMove::Teleport(steps)) => {
            assert!(steps
                .iter()
                .any(|s| matches!(s, tt_ai::Step::Cmd(tt_proto::Command::Target { .. }))));
        }
        other => panic!("expected a teleport, got {other:?}"),
    }
    let mut low = AiPlayer::new(Profile::for_difficulty(3), 1);
    assert_eq!(low.tool_move(&w, &c, player, 2, me), None);
}

/// [`cliff`] with a rock overhang (y 150..170, x 150..450) for a rope to catch.
fn cliff_with_overhang() -> Terrain {
    let mut t = cliff();
    for x in 150..450 {
        for y in 150..170 {
            t.set(x, y, m::ROCK);
        }
    }
    t
}

#[test]
fn a_rope_swing_is_found_with_the_forward_model_and_lands_on_the_cliff() {
    // #273: the same trip as the jetpack's, on the grappling rope.
    let c = content();
    let (w, me) = duel(
        &c,
        cliff_with_overhang(),
        IVec2::new(200, 399),
        IVec2::new(900, 399),
    );
    let player = w.active.expect("a").player;
    let team = w.worms.get(me).expect("w").team;
    let rope = moves::rope(&w, &c, team).expect("a rope");
    let spot = moves::stand_at(&w, 360, 200, 450).expect("cliff top");
    let mut spent = 0;
    let steps = moves::rope_plan(&w, &c, player, 2, me, rope, spot, &mut spent, 12_000)
        .expect("a swing up the cliff");
    // Play it for real, with an input delay of 3 ticks, as in a match.
    let mut sim = w.clone();
    let mut exec = tt_ai::shot::Executor::new(steps);
    let mut queue = std::collections::VecDeque::from(vec![PlayerInput::EMPTY; 3]);
    let mut roped = false;
    for _ in 0..600 {
        queue.push_back(if exec.is_done() {
            PlayerInput::EMPTY
        } else {
            exec.next(&sim, me)
        });
        let mut input = TickInput::empty(sim.tick, 2);
        input.players[player.0 as usize] = queue.pop_front().expect("q");
        sim.step(&input, &c);
        sim.events.drain().for_each(drop);
        let wm = sim.worms.get(me).expect("w");
        roped |= wm.motion.mode == MovementMode::Rope;
        if roped && exec.is_done() && wm.motion.mode == MovementMode::Walk {
            break;
        }
    }
    let wm = sim.worms.get(me).expect("w");
    assert!(roped, "it swung");
    assert_eq!(wm.motion.mode, MovementMode::Walk, "landed");
    assert!(
        wm.pos.y < Fx::from_int(300),
        "on top of the cliff: {:?}",
        wm.pos
    );
    assert_eq!(wm.health, Fx::from_int(100), "unhurt");
}
