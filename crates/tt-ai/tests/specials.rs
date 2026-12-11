//! #720: the AI plays the leader specials it used to leave alone: the Sapper's Satchel
//! Charge, the Scout's Blink and the Engineer's Steel Wall.

use tt_ai::player::{blink_escape, wall_plan};
use tt_ai::search;
use tt_ai::Shot;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Command, IVec2, PlayerId, TickInput, WormId};
use tt_sim::leaders::Leader;
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn content() -> Content {
    tt_content::load::workspace_content()
        .for_preset("intermediate")
        .expect("scheme")
}

/// Flat ground at y = 400 across 2048 px.
fn flat() -> Terrain {
    let mut t = Terrain::new(2048, 512, &MaterialTable::standard());
    for x in 0..2048 {
        for y in 400..512 {
            t.set(x, y, m::SOIL);
        }
    }
    t
}

/// Team 0's one mole at `me`, team 1's at `them` (feet), team 0 to play, leader `card`.
fn duel(c: &Content, card: &str, hp: i32, me: IVec2, them: IVec2) -> (World, WormId) {
    let mut t = flat();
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
            worms: 1,
        },
    ];
    w.setup_match(&teams, &[me, them], Fx::from_int(100))
        .expect("setup");
    // Hurt before the turn starts (lowered mid-turn, it would end the turn).
    for (_, x) in w.worms.iter_mut() {
        x.health = Fx::from_int(hp);
    }
    while w.turn.phase != TurnPhase::Aim {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
    }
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
    // The scheme's trees and pipes aren't what's tested: an open field.
    w.flora.trees.clear();
    w.pipes.pipes.clear();
    for x in 0..2048 {
        for y in 0..400 {
            w.terrain.set(x, y, m::AIR);
        }
    }
    w.terrain.finish_tick();
    let team = w.worms.get(a).expect("me").team;
    for t in &mut w.teams {
        t.leader = None;
    }
    let card = c.leaders.index_of(card).expect(card) as u16;
    w.teams[team.0 as usize].leader = Some(Leader {
        worm: a,
        card,
        start_hp: Fx::from_int(100),
    });
    for _ in 0..20 {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
        w.events.drain().for_each(drop);
    }
    (w, a)
}

#[test]
fn a_satchel_beside_an_enemy_is_worth_placing_now_the_placer_retreats() {
    let c = content();
    let (w, me) = duel(
        &c,
        "sapper",
        100,
        IVec2::new(1000, 399),
        IVec2::new(1030, 399),
    );
    let satchel = c.weapons.id_of("satchel_charge").expect("satchel");
    let shot = Shot {
        weapon: satchel,
        facing: 1,
        aim_cdeg: 0,
        hold: 0,
        target: None,
        fuse: None,
        bounce: None,
    };
    // The filter no longer counts the placer, who retreats on the 4 s fuse.
    let v = search::estimate(&w, &c, me, &shot, true);
    assert!(v > Fx::from_int(30), "filter {v:?}");
    // And it's a candidate the forward model scores well: the enemy is hurt, we aren't.
    assert!(
        search::candidates(&w, &c, w.worms.get(me).expect("me").team)
            .iter()
            .any(|s| s.weapon == satchel)
    );
    let (score, _, fired) = search::simulate(&w, &c, PlayerId(0), 2, me, &shot);
    assert!(fired, "it was placed");
    assert!(score > Fx::from_int(25), "forward model {score:?}");
}

#[test]
fn a_hurt_scout_blinks_away_from_a_close_enemy() {
    let c = content();
    let (w, me) = duel(
        &c,
        "scout",
        100,
        IVec2::new(1000, 399),
        IVec2::new(1080, 399),
    );
    // Unhurt, it stays to fight.
    assert!(blink_escape(&w, &c, me).is_none());
    let (mut w, me) = duel(
        &c,
        "scout",
        30,
        IVec2::new(1000, 399),
        IVec2::new(1080, 399),
    );
    let steps = blink_escape(&w, &c, me).expect("blinks out");
    let at = steps
        .iter()
        .find_map(|s| match s {
            tt_ai::shot::Step::Cmd(Command::Target { at }) => Some(*at),
            _ => None,
        })
        .expect("a target");
    assert!((at.x - 1080).abs() >= 300, "far from the enemy: {at:?}");
    // The blink goes through: the leader lands there.
    let mut exec = tt_ai::shot::Executor::new(steps);
    for _ in 0..120 {
        let mut i = TickInput::empty(w.tick, 2);
        if !exec.is_done() {
            i.players[0] = exec.next(&w, me);
        }
        w.step(&i, &c);
        w.events.drain().for_each(drop);
    }
    let x = w.worms.get(me).expect("me").pos.x.floor_int();
    assert!((x - 1080).abs() >= 280, "blinked to x {x}");
}

#[test]
fn an_engineer_walls_off_a_hurt_mole_from_the_enemy() {
    let c = content();
    let (w, me) = duel(
        &c,
        "engineer",
        100,
        IVec2::new(1000, 399),
        IVec2::new(1300, 399),
    );
    assert!(wall_plan(&w, &c, me).is_none(), "unhurt: no wall");
    let (mut w, me) = duel(
        &c,
        "engineer",
        40,
        IVec2::new(1000, 399),
        IVec2::new(1300, 399),
    );
    let steps = wall_plan(&w, &c, me).expect("a wall");
    let mut exec = tt_ai::shot::Executor::new(steps);
    for _ in 0..120 {
        let mut i = TickInput::empty(w.tick, 2);
        if !exec.is_done() {
            i.players[0] = exec.next(&w, me);
        }
        w.step(&i, &c);
        w.events.drain().for_each(drop);
    }
    // A concrete wall now stands between them, upright, in front of the mole.
    let pos = w.worms.get(me).expect("me").pos;
    let them = w
        .worms
        .iter()
        .find(|(id, _)| *id != me)
        .expect("them")
        .1
        .pos;
    assert!(
        w.terrain.first_solid_along_fx(pos, them).is_some(),
        "the line of fire is blocked"
    );
    let concrete = (1010..1030)
        .flat_map(|x| (340..400).map(move |y| (x, y)))
        .filter(|&(x, y)| w.terrain.material_at(x, y) == m::CONCRETE)
        .count();
    assert!(concrete > 300, "an upright wall: {concrete} px");
}
