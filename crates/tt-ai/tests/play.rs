//! #53: the AI plays real turns through the sim.

use std::path::Path;
use std::time::Instant;
use tt_ai::{AiPlayer, Profile};
use tt_fixed::Fx;
use tt_proto::{MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId, TickInput};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_sim::turn::TurnPhase;
use tt_sim::{Content, World};

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root)
        .expect("content")
        .0
        .for_preset("intermediate")
        .expect("scheme")
}

fn world(c: &Content, seed: u64) -> World {
    let mut h = ReplayHeader::new(
        c,
        seed,
        (0..2)
            .map(|t| PlayerInfo {
                name: format!("P{t}"),
                team: TeamId(t),
            })
            .collect(),
    );
    h.map_params = Some(MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    });
    tt_replay::initial_world(&h, c)
}

fn team_health(w: &World, team: u8) -> Fx {
    w.worms
        .iter()
        .filter(|(_, x)| x.team == TeamId(team) && x.is_alive())
        .fold(Fx::ZERO, |a, (_, x)| a + x.health)
}

/// Play `turns` of player 0's turns with `ai`; player 1 idles. Returns damage dealt to
/// team 1 and taken by team 0.
fn play(c: &Content, seed: u64, mut ai: AiPlayer, turns: u32) -> (Fx, Fx, AiPlayer) {
    let mut w = world(c, seed);
    let (h0, h1) = (team_health(&w, 0), team_health(&w, 1));
    let mut ours = 0;
    let mut last_turn = 0;
    while ours < turns && !matches!(w.turn.phase, TurnPhase::MatchOver { .. }) && w.tick < 200_000 {
        let mut input = TickInput::empty(w.tick, 2);
        input.players[0] = ai.input(&w, c, PlayerId(0), 2);
        if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
            input.players[1].command = Some(tt_proto::Command::SkipTurn);
        }
        w.step(&input, c);
        w.events.drain().for_each(drop);
        if w.turn.turn_number != last_turn {
            last_turn = w.turn.turn_number;
            if w.turn.team == Some(TeamId(0)) {
                ours += 1;
            }
        }
    }
    (h1 - team_health(&w, 1), h0 - team_health(&w, 0), ai)
}

#[test]
fn a_strong_ai_hurts_the_enemy_more_than_itself() {
    let c = content();
    let mut dealt = Fx::ZERO;
    let mut taken = Fx::ZERO;
    for seed in [3, 7] {
        let t0 = Instant::now();
        let (d, t, ai) = play(&c, seed, AiPlayer::new(Profile::for_difficulty(5), seed), 4);
        println!(
            "seed {seed}: dealt {d:?}, taken {t:?}, last {:?} in {:?}",
            ai.last,
            t0.elapsed()
        );
        dealt += d;
        taken += t;
    }
    assert!(dealt > Fx::from_int(60), "dealt {dealt:?}");
    assert!(dealt > taken * 2, "dealt {dealt:?} vs taken {taken:?}");
}

#[test]
fn decisions_are_deterministic() {
    let c = content();
    let w = world(&c, 5);
    let mut until_aim = w.clone();
    while !(matches!(until_aim.turn.phase, TurnPhase::Aim)
        && until_aim.turn.team == Some(TeamId(0)))
    {
        until_aim.step(&TickInput::empty(until_aim.tick, 2), &c);
    }
    let d = |seed| {
        AiPlayer::new(Profile::for_difficulty(4), seed).decide(&until_aim, &c, PlayerId(0), 2)
    };
    assert_eq!(d(1), d(1));
    assert!(d(1).is_some());
}

#[test]
fn harder_tiers_search_more() {
    let budgets: Vec<u64> = (1..=5)
        .map(|d| Profile::for_difficulty(d).sim_budget)
        .collect();
    assert!(budgets.windows(2).all(|w| w[0] <= w[1]), "{budgets:?}");
    let errors: Vec<i32> = (1..=5)
        .map(|d| Profile::for_difficulty(d).aim_error_cdeg)
        .collect();
    assert!(errors.windows(2).all(|w| w[0] >= w[1]), "{errors:?}");
}

#[test]
fn walk_to_gets_there() {
    use tt_ai::shot::Executor;
    use tt_ai::Step;
    let c = content();
    let mut w = world(&c, 5);
    while !(matches!(w.turn.phase, TurnPhase::Aim) && w.turn.team == Some(TeamId(0))) {
        w.step(&TickInput::empty(w.tick, 2), &c);
    }
    let me = w.active.expect("active").worm;
    let start = w.worms.get(me).expect("worm").pos.x.floor_int() as i32;
    // Find a reachable target 40 px either side (flat enough to walk).
    let mut best = None;
    for target in [start + 40, start - 40] {
        let mut sim = w.clone();
        let mut exec = Executor::new([Step::WalkTo(target)]);
        let mut ticks = 0;
        while !exec.is_done() && ticks < 400 {
            let mut input = TickInput::empty(sim.tick, 2);
            input.players[0] = exec.next(&sim, me);
            sim.step(&input, &c);
            ticks += 1;
        }
        let x = sim.worms.get(me).expect("worm").pos.x.floor_int() as i32;
        let gained = (x - start).abs();
        best = best.max(Some(gained));
        if (x - target).abs() <= 3 {
            return;
        }
    }
    panic!("never reached a spot 40 px away (best progress {best:?} px)");
}

#[test]
fn retreat_walks_away_from_a_live_charge() {
    let c = content();
    let mut w = world(&c, 5);
    while !(matches!(w.turn.phase, TurnPhase::Aim) && w.turn.team == Some(TeamId(0))) {
        w.step(&TickInput::empty(w.tick, 2), &c);
    }
    let me = w.active.expect("active").worm;
    let at = w.worms.get(me).expect("worm").pos;
    let dynamite = c.weapons.id_of("dynamite").expect("dynamite");
    let left = at - tt_fixed::Vec2Fx::new(Fx::from_int(20), Fx::ZERO);
    w.spawn_projectile(&c, dynamite, left, tt_fixed::Vec2Fx::ZERO, None, Some(300));
    let run = tt_ai::search::retreat_input(&w, me);
    assert_eq!(
        run.buttons,
        tt_proto::Buttons::RIGHT,
        "a charge on the left: go right"
    );
    // Nothing nearby: stay put.
    w.projectiles = Default::default();
    assert_eq!(
        tt_ai::search::retreat_input(&w, me).buttons,
        tt_proto::Buttons::empty()
    );
}
