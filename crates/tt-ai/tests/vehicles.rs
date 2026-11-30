//! #270: the AI calls in vehicles, fires their weapons, and gets out when on foot is better.

use std::path::Path;
use tt_ai::{AiPlayer, Profile, Step};
use tt_content::scheme::WeaponOverride;
use tt_content::weapon::{Ammo, LaunchKind, Tag};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Command, IVec2, PlayerId, TickInput, WormId};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn base() -> Content {
    tt_content::load::load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"))
        .expect("content")
        .0
}

/// Flat ground at y = 400; our worm at x = 200, the enemy at `them`.
fn duel(c: &Content, them: i32) -> (World, WormId) {
    let mut t = Terrain::new(2048, 512, &MaterialTable::standard());
    for x in 0..2048 {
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
            worms: 1,
        },
    ];
    w.setup_match(
        &teams,
        &[IVec2::new(200, 399), IVec2::new(them, 399)],
        Fx::from_int(100),
    )
    .expect("setup");
    while w.turn.phase != TurnPhase::Aim {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
    }
    w.turn.turn_number = 20; // past the call-ins' delay
                             // Calm air, so the scheme hash (which seeds the wind) can't change the outcome.
    w.rules.wind.range = Fx::ZERO;
    w.rules.wind.drift = Fx::ZERO;
    w.wind.current = Fx::ZERO;
    w.wind.target = Fx::ZERO;
    let me = w.active.expect("a").worm;
    let r = w.rules.movement.radius;
    let ids: Vec<WormId> = w.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let x = if id == me { 200 } else { them };
        if let Some(wm) = w.worms.get_mut(id) {
            wm.pos = Vec2Fx::new(Fx::from_int(x) + Fx::HALF, Fx::from_int(400) - r);
        }
    }
    for _ in 0..30 {
        let t = TickInput::empty(w.tick, 2);
        w.step(&t, c);
        w.events.drain().for_each(drop);
    }
    (w, me)
}

#[test]
fn it_calls_in_a_vehicle_when_only_a_vehicle_can_hurt_the_enemy_and_fires_from_it() {
    let b = base();
    let mut s = b.schemes["vehicles_only"].clone();
    // Nothing on foot: every ordinary weapon has no ammo.
    for (_, w) in b.weapons.iter() {
        let foot = !w.tags.contains(&Tag::VehicleOnly)
            && !w.tags.contains(&Tag::Fragment)
            && !matches!(w.launch, LaunchKind::VehicleEntry(_));
        if foot {
            s.weapons.insert(
                w.id.clone(),
                WeaponOverride {
                    ammo: Some(Ammo::Limited(0)),
                    ..Default::default()
                },
            );
        }
    }
    let c = b.for_match(&s, None).expect("scheme");
    let (mut w, me) = duel(&c, 600);
    let player = w.active.expect("a").player;
    let mut ai = AiPlayer::new(Profile::for_difficulty(5), 4);
    let mut rode = false;
    let mut fired_from_vehicle = false;
    for _ in 0..900 {
        let mut input = TickInput::empty(w.tick, 2);
        input.players[player.0 as usize] = ai.input(&w, &c, player, 2);
        w.step(&input, &c);
        for e in w.events.drain() {
            if let tt_proto::SimEvent::Fired { weapon, .. } = e {
                let vehicle_weapon = c
                    .weapons
                    .get(weapon)
                    .is_some_and(|x| x.tags.contains(&Tag::VehicleOnly));
                fired_from_vehicle |= vehicle_weapon;
            }
        }
        rode |= w.vehicle_of(me).is_some();
        if fired_from_vehicle {
            break;
        }
    }
    assert!(rode, "called a vehicle in");
    assert!(fired_from_vehicle, "and fired its weapon");
}

#[test]
fn it_gets_out_when_on_foot_is_better() {
    let c = base().for_preset("vehicles_only").expect("scheme");
    let (mut w, me) = duel(&c, 700);
    // Riding a helicopter, whose bomb only drops straight down: the enemy is far off.
    let heli = c.vehicle_id("helicopter").expect("heli");
    let feet = w.worms.get(me).expect("w").pos + Vec2Fx::new(Fx::ZERO, Fx::from_int(5));
    let id = w
        .spawn_vehicle(&c, tt_proto::VehicleKindId(heli), feet)
        .expect("spawn");
    assert!(w.board(&c, me, id));
    let mut ai = AiPlayer::new(Profile::for_difficulty(5), 4);
    let steps = ai.vehicle_move(&w, &c, me).expect("a vehicle move");
    assert_eq!(steps, [Step::Cmd(Command::ToggleVehicle)]);
}

/// `vehicles_only` with every ordinary weapon out of ammo: only vehicle weapons can hurt.
fn vehicles_only_no_foot(b: &Content) -> Content {
    let mut s = b.schemes["vehicles_only"].clone();
    for (_, w) in b.weapons.iter() {
        let foot = !w.tags.contains(&Tag::VehicleOnly)
            && !w.tags.contains(&Tag::Fragment)
            && !matches!(w.launch, LaunchKind::VehicleEntry(_));
        if foot {
            s.weapons.insert(
                w.id.clone(),
                WeaponOverride {
                    ammo: Some(Ammo::Limited(0)),
                    ..Default::default()
                },
            );
        }
    }
    b.for_match(&s, None).expect("scheme")
}

#[test]
fn a_riding_ai_drives_to_where_its_weapons_reach_then_fires() {
    // #275: from the ground, 250 px away, the helicopter's bomb (straight down) and rockets
    // can't reach the enemy; flown somewhere, one of them can.
    let c = vehicles_only_no_foot(&base());
    let (mut w, me) = duel(&c, 450);
    let heli = c.vehicle_id("helicopter").expect("heli");
    let feet = w.worms.get(me).expect("w").pos + Vec2Fx::new(Fx::ZERO, Fx::from_int(5));
    let id = w
        .spawn_vehicle(&c, tt_proto::VehicleKindId(heli), feet)
        .expect("spawn");
    assert!(w.board(&c, me, id));
    let player = w.active.expect("a").player;
    let mut ai = AiPlayer::new(Profile::for_difficulty(5), 4);
    // Staying put can't hurt it; some drive (over it, or up for the rockets) can.
    let steps = ai.drive_move(&w, &c, player, 2, me).expect("a drive");
    assert!(
        matches!(steps.as_slice(), [Step::Hold(..), Step::Wait(_)]),
        "{steps:?}"
    );
    // Played for real: it drives, then hurts the enemy.
    let them = w
        .worms
        .iter()
        .map(|(id, _)| id)
        .find(|id| *id != me)
        .expect("them");
    let mut ai = AiPlayer::new(Profile::for_difficulty(5), 4);
    let start = w.vehicle_of(me).expect("riding").1.pos;
    let mut moved = false;
    for _ in 0..1500 {
        let mut input = TickInput::empty(w.tick, 2);
        input.players[player.0 as usize] = ai.input(&w, &c, player, 2);
        w.step(&input, &c);
        w.events.drain().for_each(drop);
        if let Some((_, v)) = w.vehicle_of(me) {
            moved |= (v.pos - start).length() > Fx::from_int(40);
        }
        if w.worms
            .get(them)
            .is_some_and(|t| t.health < Fx::from_int(100))
        {
            break;
        }
    }
    assert!(moved, "it drove");
    assert!(
        w.worms
            .get(them)
            .is_some_and(|t| t.health < Fx::from_int(100)),
        "and hit the enemy"
    );
}
