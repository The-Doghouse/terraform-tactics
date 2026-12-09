//! #726: the AI plays the signature weapons of #524. Its forward model counts what a gas
//! cloud will still do after the shot settles, a black hole's collapse scores, and boosts
//! are played before the shots that make them worth it.

use tt_ai::search;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, PlayerId, TickInput, WormId};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn content() -> Content {
    tt_content::load::workspace_content()
        .for_preset("crazy_crates")
        .expect("scheme")
}

/// One worm against two, on flat ground at y = 400.
fn duel(c: &Content, me: IVec2, them: [IVec2; 2]) -> (World, WormId) {
    let mut t = Terrain::new(1400, 512, &MaterialTable::standard());
    for x in 0..1400 {
        for y in 400..512 {
            t.set(x, y, m::ROCK);
        }
    }
    t.water_level = Fx::from_int(504);
    t.finish_tick();
    let mut w = World::with_terrain(3, c, t);
    let teams = [
        TeamSetup {
            player: PlayerId(0),
            worms: 1,
        },
        TeamSetup {
            player: PlayerId(1),
            worms: 2,
        },
    ];
    w.setup_match(&teams, &[me, them[0], them[1]], Fx::from_int(100))
        .expect("setup");
    while w.turn.phase != TurnPhase::Aim {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
        w.events.drain().for_each(drop);
    }
    let a = w.active.expect("active").worm;
    let r = w.rules.movement.radius;
    let mine = w.worms.get(a).map(|x| x.team);
    let mut k = 0;
    let ids: Vec<WormId> = w.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let feet = if id == a {
            me
        } else if w.worms.get(id).map(|x| x.team) == mine {
            IVec2::new(60, 399) // a teammate, far behind
        } else {
            k += 1;
            them[k - 1]
        };
        if let Some(x) = w.worms.get_mut(id) {
            x.pos = Vec2Fx::new(
                Fx::from_int(feet.x) + Fx::HALF,
                Fx::from_int(feet.y + 1) - r,
            );
        }
    }
    w.objects.retain(|_, _| false);
    for _ in 0..30 {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
        w.events.drain().for_each(drop);
    }
    (w, a)
}

fn give(w: &mut World, c: &Content, me: WormId, id: &str) -> tt_proto::WeaponId {
    let weapon = c.weapons.id_of(id).expect(id);
    let team = w.worms.get(me).expect("me").team;
    let _ = w.ammo(c, team, weapon);
    w.teams[team.0 as usize].ammo[weapon.0 as usize] = Some(3);
    weapon
}

/// The best forward-model score of `weapon`'s candidates (the top `keep` by the filter).
fn best(w: &World, c: &Content, me: WormId, weapon: tt_proto::WeaponId) -> Fx {
    let team = w.worms.get(me).expect("me").team;
    let mut shots: Vec<_> = search::candidates(w, c, team)
        .into_iter()
        .filter(|s| s.weapon == weapon)
        .map(|s| (search::estimate(w, c, me, &s, true), s))
        .collect();
    shots.sort_by_key(|(e, _)| -*e);
    let player = w.active.expect("a").player;
    shots
        .iter()
        .take(12)
        .map(|(_, s)| {
            let r = search::simulate(w, c, player, 2, me, s);
            r.0
        })
        .max()
        .unwrap_or(Fx::ZERO)
}

#[test]
fn a_stink_bomb_scores_for_the_gas_it_leaves() {
    let c = content();
    let (mut w, me) = duel(
        &c,
        IVec2::new(300, 399),
        [IVec2::new(560, 399), IVec2::new(590, 399)],
    );
    let stink = give(&mut w, &c, me, "stink_bomb");
    let s = best(&w, &c, me, stink);
    eprintln!("stink bomb best {s:?}");
    assert!(s > Fx::from_int(25), "stink bomb {s:?}");
}

#[test]
fn a_black_hole_scores_for_its_collapse() {
    let c = content();
    let (mut w, me) = duel(
        &c,
        IVec2::new(300, 399),
        [IVec2::new(600, 399), IVec2::new(660, 399)],
    );
    let hole = give(&mut w, &c, me, "black_hole");
    let s = best(&w, &c, me, hole);
    eprintln!("black hole best {s:?}");
    assert!(s > Fx::from_int(25), "black hole {s:?}");
}

#[test]
fn double_damage_goes_before_a_big_shot_and_not_a_small_one() {
    use tt_ai::player::{boost_for_shot, Decision};
    let c = content();
    let (mut w, me) = duel(
        &c,
        IVec2::new(300, 399),
        [IVec2::new(560, 399), IVec2::new(590, 399)],
    );
    let rally = give(&mut w, &c, me, "double_damage");
    let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
    let shot = tt_ai::Shot {
        weapon: bazooka,
        facing: 1,
        aim_cdeg: 3000,
        hold: 40,
        target: None,
        fuse: None,
        bounce: None,
    };
    let d = |score: i32| Decision {
        chosen: shot,
        planned: shot,
        score: Fx::from_int(score),
        candidates: 1,
        simulated: 1,
        ticks: 0,
    };
    assert_eq!(boost_for_shot(&w, &c, me, &d(40)), Some(rally));
    assert_eq!(boost_for_shot(&w, &c, me, &d(12)), None);
}
