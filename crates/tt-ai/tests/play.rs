//! #53: the AI plays real turns through the sim.

use std::time::Instant;
use tt_ai::{AiPlayer, Profile};
use tt_fixed::Fx;
use tt_proto::{MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId, TickInput};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_sim::turn::TurnPhase;
use tt_sim::{Content, World};

fn content() -> Content {
    tt_content::load::workspace_content()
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
    for seed in [3, 7, 11] {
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
    // The first of a few maps where the opening shot is worth taking (on some, nothing
    // scores and the AI rightly declines): the same AI decides the same way twice.
    let mut decided = 0;
    for map_seed in 5..12 {
        let w = world(&c, map_seed);
        let mut until_aim = w.clone();
        while !(matches!(until_aim.turn.phase, TurnPhase::Aim)
            && until_aim.turn.team == Some(TeamId(0)))
        {
            until_aim.step(&TickInput::empty(until_aim.tick, 2), &c);
        }
        let d = |seed| {
            AiPlayer::new(Profile::for_difficulty(4), seed).decide(&until_aim, &c, PlayerId(0), 2)
        };
        assert_eq!(d(1), d(1), "map {map_seed}");
        if d(1).is_some() {
            decided += 1;
            if decided == 2 {
                break;
            }
        }
    }
    assert!(decided >= 2, "it took a shot on some maps");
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

fn first_worm(w: &World, team: u8) -> tt_proto::WormId {
    w.worms
        .iter()
        .find(|(_, x)| x.team == TeamId(team) && x.is_alive())
        .map(|(id, _)| id)
        .expect("a worm")
}

/// Fill a box of bedrock around `at`, keeping a pocket for the worm there.
fn entomb(w: &mut World, at: tt_proto::Vec2Fx, half: i32) {
    let (cx, cy) = (at.x.floor_int() as i32, at.y.floor_int() as i32);
    for y in cy - half..=cy + half {
        for x in cx - half..=cx + half {
            if (x - cx).pow(2) + (y - cy).pow(2) > 64 {
                w.terrain.set(x, y, tt_terrain::materials::BEDROCK);
            }
        }
    }
    w.terrain.finish_tick();
}

#[test]
fn an_air_strike_on_a_worm_under_a_roof_isnt_worth_much() {
    // #187: strikes were valued at the target, ignoring the roof they'd hit first.
    let c = content();
    let mut w = world(&c, 3);
    let me = first_worm(&w, 0);
    let enemy = w.worms.get(first_worm(&w, 1)).expect("e").pos;
    let strike = tt_ai::Shot {
        weapon: c.weapons.id_of("air_strike").expect("air strike"),
        facing: 1,
        aim_cdeg: 0,
        hold: 0,
        target: Some(tt_proto::IVec2::new(
            enemy.x.floor_int() as i32,
            enemy.y.floor_int() as i32,
        )),
        fuse: None,
        bounce: None,
    };
    let open = tt_ai::search::estimate(&w, &c, me, &strike, false);
    assert!(
        open > Fx::ZERO,
        "in the open it's worth something: {open:?}"
    );
    // A thick roof 80 px above the enemy: the bombs go off up there.
    let (ex, ey) = (enemy.x.floor_int() as i32, enemy.y.floor_int() as i32);
    for y in ey - 100..ey - 80 {
        for x in ex - 60..ex + 60 {
            w.terrain.set(x, y, tt_terrain::materials::ROCK);
        }
    }
    w.terrain.finish_tick();
    let roofed = tt_ai::search::estimate(&w, &c, me, &strike, false);
    assert!(
        roofed < open,
        "the roof takes the blast: {roofed:?} vs {open:?}"
    );
    assert_eq!(roofed, Fx::ZERO, "nothing reaches the worm 80 px below");
}

#[test]
fn with_nothing_worth_hitting_it_spends_no_limited_ammo() {
    // #187: with every score ≤ 0 the softmax still picked a shot, burning strikes and
    // donkeys at nothing. Now it fires an infinite weapon that does no harm, or passes.
    let c = content();
    for seed in 1..=3 {
        let mut w = world(&c, seed);
        let enemies: Vec<_> = w
            .worms
            .iter()
            .filter(|(_, x)| x.team == TeamId(1))
            .map(|(_, x)| x.pos)
            .collect();
        for at in enemies {
            entomb(&mut w, at, 56);
        }
        while w.active.is_none() || w.turn.phase != TurnPhase::Aim {
            let t = TickInput::empty(w.tick, 2);
            w.step(&t, &c);
        }
        let player = w.active.expect("active").player;
        let team = w.worms.get(w.active.expect("a").worm).expect("w").team;
        let mut ai = AiPlayer::new(Profile::for_difficulty(5), seed);
        if let Some(d) = ai.decide(&w, &c, player, 2) {
            let ammo = w
                .weapon_status(&c, team, d.chosen.weapon)
                .and_then(|s| s.ammo);
            assert_eq!(
                ammo,
                None,
                "seed {seed}: spent a limited {:?} (score {:?})",
                c.weapons.get(d.chosen.weapon).map(|x| &x.id),
                d.score
            );
            assert!(d.score >= Fx::ZERO);
        }
    }
}

#[test]
fn under_input_delay_it_plans_once_per_shot() {
    // #186: with lockstep's input delay, the plan ran out before the shot reached the sim;
    // the phase was still Aim, so the AI planned (and sometimes sent) a second shot.
    let c = content();
    let (mut plans, mut fired, mut turns) = (0u32, 0u32, 0u32);
    for seed in 1..=3 {
        let mut w = world(&c, seed);
        let mut ai = AiPlayer::new(Profile::for_difficulty(5), seed);
        let mut queue: std::collections::VecDeque<tt_proto::PlayerInput> =
            (0..4).map(|_| tt_proto::PlayerInput::EMPTY).collect();
        let mut last_turn = 0;
        while turns < 6 * seed as u32 && w.tick < 60_000 {
            let before = ai.last.clone();
            queue.push_back(ai.input(&w, &c, PlayerId(0), 2));
            if ai.last.is_some() && ai.last != before {
                plans += 1; // a new shot decision
            }
            let mut input = TickInput::empty(w.tick, 2);
            input.players[0] = queue.pop_front().unwrap_or_default();
            if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
                input.players[1].command = Some(tt_proto::Command::SkipTurn);
            }
            w.step(&input, &c);
            for e in w.events.drain() {
                if let tt_proto::SimEvent::Fired { worm, .. } = e {
                    if w.worms.get(worm).is_some_and(|x| x.team == TeamId(0)) {
                        fired += 1;
                    }
                }
            }
            if w.turn.turn_number != last_turn {
                last_turn = w.turn.turn_number;
                if w.turn.team == Some(TeamId(0)) {
                    turns += 1;
                }
            }
        }
    }
    // One shot decision per shot fired (a shot that misfires is rare).
    assert!(fired > 0);
    assert!(
        plans <= fired + 1,
        "{plans} shot decisions for {fired} shots in {turns} turns"
    );
}

#[test]
fn turning_around_under_input_delay_doesnt_walk_the_worm() {
    // #185: Face held the arrow until the world showed the turn, which under a 3+ tick
    // input delay meant several presses: the worm walked off the spot it had aimed from.
    let c = content();
    let mut w = world(&c, 4);
    while w.active.is_none() || w.turn.phase != TurnPhase::Aim {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, &c);
    }
    let a = w.active.expect("active");
    let start = w.worms.get(a.worm).expect("w");
    let (x0, f0) = (start.pos.x, start.motion.facing.sign());
    let mut exec = tt_ai::shot::Executor::new([tt_ai::Step::Face(-f0)]);
    let mut queue: std::collections::VecDeque<tt_proto::PlayerInput> =
        (0..4).map(|_| tt_proto::PlayerInput::EMPTY).collect();
    for _ in 0..40 {
        queue.push_back(exec.next(&w, a.worm));
        let mut input = TickInput::empty(w.tick, 2);
        input.players[a.player.0 as usize] = queue.pop_front().unwrap_or_default();
        w.step(&input, &c);
    }
    let now = w.worms.get(a.worm).expect("w");
    assert_eq!(now.motion.facing.sign(), -f0, "turned around");
    assert_eq!(now.pos.x, x0, "without taking a step");
    assert!(exec.is_done());
}

/// Flat ground at y = 300 for x < 400, then a cliff down to the sea (water at 450).
fn cliff_world(c: &Content) -> (World, tt_proto::WormId) {
    let mut t = tt_terrain::Terrain::new(1024, 512, &tt_terrain::MaterialTable::standard());
    for x in 0..1024 {
        let top = if x < 400 { 300 } else { 500 };
        for y in top..512 {
            t.set(x, y, tt_terrain::materials::SOIL);
        }
    }
    t.water_level = Fx::from_int(450);
    t.finish_tick();
    let mut w = World::with_terrain(1, c, t);
    let r = w.rules.movement.radius;
    let worm = w.spawn_worm(TeamId(0), tt_proto::IVec2::new(370, 299), Fx::from_int(100));
    if let Some(x) = w.worms.get_mut(worm) {
        x.pos.y = Fx::from_int(300) - r;
    }
    (w, worm)
}

#[test]
fn walking_paths_into_the_sea_or_off_cliffs_are_unsafe() {
    // #188: WalkTo held a direction toward a spot "reachable" in the field (by a drop),
    // and the worm walked off a ledge and drowned.
    let c = content();
    let (w, me) = cliff_world(&c);
    let at = w.worms.get(me).expect("w").pos;
    assert!(tt_ai::search::safe_walk(&w, at, 200), "inland is fine");
    assert!(
        !tt_ai::search::safe_walk(&w, at, 440),
        "over the cliff into the sea"
    );
}

#[test]
fn retreat_doesnt_run_off_a_ledge() {
    let c = content();
    let (mut w, me) = cliff_world(&c);
    // A charge inland of the worm, which stands 8 px from the cliff edge.
    if let Some(x) = w.worms.get_mut(me) {
        x.pos.x = Fx::from_int(392);
    }
    let dynamite = c.weapons.id_of("dynamite").expect("dynamite");
    w.spawn_projectile(
        &c,
        dynamite,
        tt_fixed::Vec2Fx::from_ints(330, 290),
        tt_fixed::Vec2Fx::ZERO,
        None,
        Some(300),
    );
    let input = tt_ai::search::retreat_input(&w, me);
    assert!(
        !input.buttons.contains(tt_proto::Buttons::RIGHT),
        "it would walk off the cliff"
    );
}

#[test]
fn an_expired_deadline_cuts_the_whole_search_short_but_still_picks_a_shot() {
    // #189: the deadline was only polled between forward sims; the filter (~1,600
    // candidates at tier 5) and better_spot ran uncapped.
    let c = content();
    // A world where tier 5 has a shot worth taking (it passes when nothing scores, #187).
    // Which seed that is depends on the content hash, so search rather than pin one.
    let (w, _player, me, d_full, full_time, r, rushed_time, rushed) = (1..40u64)
        .find_map(|seed| {
            let mut w = world(&c, seed);
            while w.active.is_none() || w.turn.phase != TurnPhase::Aim {
                let t = TickInput::empty(w.tick, 2);
                w.step(&t, &c);
            }
            let player = w.active.expect("a").player;
            let me = w.active.expect("a").worm;
            let mut full = AiPlayer::new(Profile::for_difficulty(5), 9);
            let t0 = Instant::now();
            let d = full.decide(&w, &c, player, 2)?;
            let full_time = t0.elapsed();
            // …and one clear enough that the filter alone still takes it. The deadline
            // passes after the filter's first polls: with ammo priced (#688) the first few
            // dozen candidates (one limited weapon's) may not pay, so let it see the rest.
            let mut polls = 0u32;
            let mut rushed =
                AiPlayer::new(Profile::for_difficulty(5), 9).with_deadline(move || {
                    polls += 1;
                    polls > 40
                });
            let t1 = Instant::now();
            let r = rushed.decide(&w, &c, player, 2)?;
            Some((w, player, me, d, full_time, r, t1.elapsed(), rushed))
        })
        .expect("some world has a shot");
    let (mut rushed, d) = (rushed, r);
    assert_eq!(d.simulated, 0, "no forward sims after the deadline");
    assert!(d_full.simulated > 0);
    assert!(rushed_time < full_time, "{rushed_time:?} vs {full_time:?}");
    assert_eq!(
        rushed.better_spot(&w, &c, me),
        None,
        "no walking search either"
    );
}

/// Ticks from player 0's first `TurnStarted` to its first `Fired`, and the aims its worm
/// showed on the way (#343).
fn first_shot(c: &Content, seed: u64, mut ai: AiPlayer) -> (u64, Vec<Fx>) {
    let mut w = world(c, seed);
    let mut started = None;
    let mut aims = Vec::new();
    while w.tick < 20_000 {
        let mut input = TickInput::empty(w.tick, 2);
        input.players[0] = ai.input(&w, c, PlayerId(0), 2);
        if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
            input.players[1].command = Some(tt_proto::Command::SkipTurn);
        }
        w.step(&input, c);
        for e in w.events.drain() {
            match e {
                tt_proto::SimEvent::TurnStarted { team, .. }
                    if team == TeamId(0) && started.is_none() =>
                {
                    started = Some(w.tick);
                }
                tt_proto::SimEvent::Fired { .. } if started.is_some() => {
                    return (w.tick - started.unwrap_or(0), aims);
                }
                _ => {}
            }
        }
        if started.is_some() {
            if let Some(a) = w.active.and_then(|a| w.worms.get(a.worm)) {
                if aims.last() != Some(&a.aim) {
                    aims.push(a.aim);
                }
            }
        }
    }
    panic!("never fired");
}

#[test]
fn watchable_pacing_gives_people_time_to_follow_the_turn() {
    // #343: the hand-over, a think, the weapon, the aim sweeping across, then the shot.
    let c = content();
    // A seed whose first shot is aimed, so the sweep has something to show (on some maps
    // the AI's best first move is a strike or a tool). Searched for, rather than pinned,
    // so content and scheme changes that move every map don't break the test (#607).
    // Both must aim: the paced AI decides from a later tick, when the world (idling moles,
    // drifting wind) may make another kind of shot its best.
    let (fast, slow) = (1..=40)
        .filter_map(|s| {
            let fast = first_shot(&c, s, AiPlayer::new(Profile::for_difficulty(5), 8));
            if fast.1.len() < 2 || fast.0 >= 600 {
                return None;
            }
            let slow = first_shot(
                &c,
                s,
                AiPlayer::new(Profile::for_difficulty(5), 8).with_pacing(tt_ai::Pacing::WATCHABLE),
            );
            (slow.1.len() >= 2).then_some((fast, slow))
        })
        .next()
        .expect("some seed's first shot is aimed");
    assert!(slow.0 >= 180, "first shot after {} ticks", slow.0);
    assert!(slow.0 > fast.0 + 150, "{} vs {}", slow.0, fast.0);
    assert!(
        slow.1.len() > fast.1.len() + 3,
        "the aim moves over several ticks: {:?} vs {:?}",
        slow.1.len(),
        fast.1.len()
    );
}

/// #377: an AI handed to a browser worker as bytes, planned there and handed back, plays
/// exactly as one that never left. Here: serialize mid-match (with a plan in hand) and
/// compare every input for the next stretch of turns, then plan on the copy.
#[test]
fn a_serialized_ai_plays_exactly_like_the_original() {
    let c = content();
    let mut w = world(&c, 7);
    let mut a = AiPlayer::new(Profile::for_difficulty(5), 3);
    let mut b: Option<AiPlayer> = None;
    let mut planned_copy = false;
    while w.tick < 6_000 && !matches!(w.turn.phase, TurnPhase::MatchOver { .. }) {
        let mut input = TickInput::empty(w.tick, 2);
        // Plan the copy the way the worker would: prepare on a deserialized player.
        if let Some(bb) = b.as_mut() {
            if !planned_copy && bb.needs_plan(&w, PlayerId(0)) {
                let bytes = postcard::to_allocvec(&*bb).expect("ser");
                let mut moved: AiPlayer = postcard::from_bytes(&bytes).expect("de");
                moved.prepare(&w, &c, PlayerId(0), 2);
                *bb = moved;
                planned_copy = true;
            }
        }
        let ia = a.input(&w, &c, PlayerId(0), 2);
        if let Some(bb) = b.as_mut() {
            assert_eq!(bb.input(&w, &c, PlayerId(0), 2), ia, "tick {}", w.tick);
        }
        input.players[0] = ia;
        input.players[1] = a_idle(&w);
        w.step(&input, &c);
        w.events.drain().for_each(drop);
        if b.is_none() && w.tick == 400 {
            let bytes = postcard::to_allocvec(&a).expect("serialize");
            b = Some(postcard::from_bytes(&bytes).expect("deserialize"));
        }
    }
    assert!(
        b.is_some() && planned_copy,
        "the copy planned at least once"
    );
}

fn a_idle(w: &World) -> tt_proto::PlayerInput {
    let mut p = tt_proto::PlayerInput::EMPTY;
    if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
        p.command = Some(tt_proto::Command::SkipTurn);
    }
    p
}

/// A flat floor across the map, the turn's worm (team 0) at x = 300 on it, one enemy at
/// `enemy_x`, and every other worm far off at the right edge; stepped to team 0's Aim.
fn flat_duel(c: &Content, enemy_x: i32) -> (World, tt_proto::WormId, tt_proto::WormId) {
    let mut w = world(c, 3);
    for _ in 0..4000 {
        if w.turn.team == Some(TeamId(0)) && matches!(w.turn.phase, TurnPhase::Aim) {
            break;
        }
        let mut input = TickInput::empty(w.tick, 2);
        if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
            input.players[1].command = Some(tt_proto::Command::SkipTurn);
        }
        // A tap starts a turn waiting in Ready.
        if matches!(w.turn.phase, TurnPhase::Ready { .. }) && w.tick.is_multiple_of(2) {
            let who = w.turn.team.map_or(0, |t| t.0 as usize);
            input.players[who].buttons = tt_proto::Buttons::FINE;
        }
        w.step(&input, c);
        w.events.drain().for_each(drop);
    }
    assert_eq!(w.turn.team, Some(TeamId(0)));
    let (wd, ht) = (w.terrain.width() as i32, w.terrain.height() as i32);
    let floor = ht * 6 / 10;
    for x in 0..wd {
        for y in 0..ht {
            let m = if (floor..floor + 30).contains(&y) {
                tt_terrain::materials::ROCK
            } else {
                tt_terrain::materials::AIR
            };
            w.terrain.set(x, y, m);
        }
    }
    w.terrain.finish_tick();
    let me = w.turn.worm.expect("turn worm");
    let enemy = first_worm(&w, 1);
    let r = w.rules.movement.radius;
    let ids: Vec<_> = w.worms.iter().map(|(id, _)| id).collect();
    for (i, id) in ids.into_iter().enumerate() {
        let x = if id == me {
            300
        } else if id == enemy {
            enemy_x
        } else {
            wd - 40 - 14 * i as i32
        };
        let o = w.worms.get_mut(id).expect("worm");
        o.pos = tt_proto::Vec2Fx::new(Fx::from_int(x), Fx::from_int(floor) - r);
        o.vel = tt_proto::Vec2Fx::ZERO;
        o.motion.peak_y = o.pos.y; // moved, not fallen
    }
    (w, me, enemy)
}

#[test]
fn the_ai_walks_a_mole_bomb_into_an_enemy() {
    // #502: walking bombs were left out of the search; now the filter sees where one walks
    // and the forward model plays the walk.
    let c = content();
    let (w, me, enemy) = flat_duel(&c, 460);
    let bomb = |facing| tt_ai::Shot {
        weapon: c.weapons.id_of("mole_bomb").expect("mole bomb"),
        facing,
        aim_cdeg: 0,
        hold: 0,
        target: None,
        fuse: None,
        bounce: None,
    };
    assert!(tt_ai::search::estimate(&w, &c, me, &bomb(1), false) > Fx::ZERO);
    assert_eq!(
        tt_ai::search::estimate(&w, &c, me, &bomb(-1), false),
        Fx::ZERO
    );
    let (score, _, fired) = tt_ai::search::simulate(&w, &c, PlayerId(0), 2, me, &bomb(1));
    assert!(fired, "fired");
    assert!(score > Fx::from_int(20), "it reached the enemy: {score:?}");
    let _ = enemy;
}

#[test]
fn a_planned_bounce_setting_is_set_before_the_throw() {
    // #502: a shot planned on low bounce toggles the team's setting first.
    let c = content();
    let (w, me, _) = flat_duel(&c, 460);
    let grenade = tt_ai::Shot {
        weapon: c.weapons.id_of("grenade").expect("grenade"),
        facing: 1,
        aim_cdeg: 3000,
        hold: 30,
        target: None,
        fuse: Some(3),
        bounce: Some(true),
    };
    let mut sim = w.clone();
    let mut exec = tt_ai::shot::Executor::new(grenade.steps());
    for _ in 0..200 {
        let mut input = TickInput::empty(sim.tick, 2);
        input.players[0] = exec.next(&sim, me);
        sim.step(&input, &c);
        sim.events.drain().for_each(drop);
        if sim.projectiles.iter().next().is_some() {
            break;
        }
    }
    assert!(sim.teams[0].low_bounce, "set to low");
    let (_, g) = sim.projectiles.iter().next().expect("thrown");
    assert!(g.low_bounce, "and thrown on it");
}

/// Step until team 0's turn can be acted on.
fn to_team0_turn(w: &mut World, c: &Content) {
    while !(w.turn.team == Some(TeamId(0))
        && w.active.is_some()
        && matches!(w.turn.phase, TurnPhase::Ready { .. } | TurnPhase::Aim))
    {
        let mut input = TickInput::empty(w.tick, 2);
        if w.turn.team == Some(TeamId(1)) && matches!(w.turn.phase, TurnPhase::Aim) {
            input.players[1].command = Some(tt_proto::Command::SkipTurn);
        }
        w.step(&input, c);
        w.events.drain().for_each(drop);
        assert!(w.tick < 5000, "a turn for team 0");
    }
}

#[test]
fn the_ai_crafts_a_weapon_it_can_afford_then_plays_on() {
    // #610, #693: with materials for a weapon mod it crafts one at the start of its turn.
    let c = content();
    let mut w = world(&c, 4);
    to_team0_turn(&mut w, &c);
    let k = w.rules.craft.kinds;
    let t = &mut w.teams[0];
    t.salvage.clear();
    t.salvage.resize(c.craft.salvage.len(), 0);
    t.salvage[k.stone.expect("stone").0 as usize] = 2;
    t.salvage[k.powder.expect("powder").0 as usize] = 1;
    let mut ai = AiPlayer::new(Profile::for_difficulty(4), 1);
    let mut crafted = false;
    for _ in 0..200 {
        let mut input = TickInput::empty(w.tick, 2);
        input.players[0] = ai.input(&w, &c, PlayerId(0), 2);
        w.step(&input, &c);
        crafted |= w
            .events
            .drain()
            .any(|e| matches!(e, tt_proto::SimEvent::Crafted { .. }));
        if crafted {
            break;
        }
    }
    assert!(crafted, "it crafted");
    // Which mod is the team's taste (#693); one is loaded.
    assert!(w.teams[0].weapon_mod.is_some());
    // And the turn goes on to a shot or a skip, not a stall.
    let turn = w.turn.turn_number;
    for _ in 0..3000 {
        if w.turn.turn_number != turn {
            break;
        }
        let mut input = TickInput::empty(w.tick, 2);
        input.players[0] = ai.input(&w, &c, PlayerId(0), 2);
        w.step(&input, &c);
        w.events.drain().for_each(drop);
    }
    assert_ne!(w.turn.turn_number, turn, "the turn ended");
}

#[test]
fn a_healthy_ai_doesnt_waste_materials_on_first_aid() {
    let c = content();
    let mut w = world(&c, 4);
    to_team0_turn(&mut w, &c);
    let k = w.rules.craft.kinds;
    let t = &mut w.teams[0];
    t.salvage.clear();
    t.salvage.resize(c.craft.salvage.len(), 0);
    t.salvage[k.crystal.expect("c").0 as usize] = 1;
    t.salvage[k.stone.expect("s").0 as usize] = 1;
    let worm = w.active.expect("active").worm;
    assert_eq!(tt_ai::craft_choice(&w, &c, worm), None, "full health");
    w.worms.get_mut(worm).expect("w").health = Fx::from_int(30);
    assert_eq!(
        tt_ai::craft_choice(&w, &c, worm),
        c.craft.recipe_id("first_aid"),
        "hurt: heal"
    );
}

#[test]
fn the_reckoning_toll_counts_death_blasts_on_moles_nearby() {
    // #567: a doomed mole goes off after the retreat; the forward model counts its blast on
    // the moles round it (a kill next to your own mole costs you).
    let c = content();
    let mut w = world(&c, 3);
    let ids: Vec<_> = w.worms.iter().map(|(id, _)| id).collect();
    let (doomed, near, far) = (ids[0], ids[1], ids[2]);
    let at = w.worms.get(doomed).expect("mole").pos;
    if let Some(m) = w.worms.get_mut(doomed) {
        m.health = Fx::ZERO;
        m.doom = Some(tt_proto::DamageSource::Fall);
    }
    if let Some(m) = w.worms.get_mut(near) {
        m.pos = at + tt_proto::Vec2Fx::from_ints(12, 0);
    }
    if let Some(m) = w.worms.get_mut(far) {
        m.pos = at + tt_proto::Vec2Fx::from_ints(400, 0);
    }
    let toll = tt_ai::search::reckoning_toll(&w, &c);
    let hit = |id| toll.iter().find(|(w, _)| *w == id).map(|(_, h)| *h);
    let h = hit(near).expect("the neighbour is in reach");
    assert!(h > Fx::from_int(5) && h <= Fx::from_int(25), "{h:?}");
    assert_eq!(hit(far), None, "out of reach");
    assert_eq!(hit(doomed), None, "the doomed don't count themselves");
    // Off without deferred death: nobody is ever doomed.
    let mut w2 = world(&c, 3);
    w2.rules.death_blast = None;
    assert!(tt_ai::search::reckoning_toll(&w2, &c).is_empty());
}

#[test]
fn two_ais_draft_the_pool_quickly_and_take_the_best_cards() {
    // #716: in `pro` the teams draft four weapons each before the first turn.
    let c = tt_content::load::workspace_content()
        .for_preset("pro")
        .expect("pro");
    let mut w = world(&c, 9);
    assert_eq!(w.turn.phase, TurnPhase::Draft);
    let mut ais = [
        AiPlayer::new(Profile::for_difficulty(4), 1),
        AiPlayer::new(Profile::for_difficulty(4), 2),
    ];
    while w.turn.phase == TurnPhase::Draft && w.tick < 600 {
        let mut input = TickInput::empty(w.tick, 2);
        for (p, ai) in ais.iter_mut().enumerate() {
            input.players[p] = ai.input(&w, &c, PlayerId(p as u8), 2);
        }
        w.step(&input, &c);
        w.events.drain().for_each(drop);
    }
    // FAST pacing: a pick a tick or two, never the clock's 12 s.
    assert!(w.tick < 60, "the draft took {} ticks", w.tick);
    assert_ne!(w.turn.phase, TurnPhase::Draft);
    let d = w.turn.draft.as_ref().expect("draft");
    assert!(w.teams.iter().all(|t| t.drafted.len() == 4));
    // The first pick is one of the best cards on the board.
    let first = w.teams[d.order[0].0 as usize].drafted[0];
    assert!(
        d.pool[..4].contains(&first)
            || {
                let def = c.weapons.get(first).expect("weapon");
                matches!(def.launch, tt_content::weapon::LaunchKind::VehicleEntry(_))
            || def.effects.iter().any(|e| matches!(e, tt_content::weapon::EffectSpec::Explosion(x) if x.damage >= Fx::from_int(50)))
            }
    );
}
