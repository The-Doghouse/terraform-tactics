//! Set pieces (#696) work through the systems already in the sim: a cut chain drops the
//! boulder onto whoever is under it, a breached dam floods the ground below, and one barrel
//! of an ammo dump sets off the rest.

use tt_content::weapon::EffectSpec;
use tt_mapgen::setpieces::{build_dam, hang_boulder};
use tt_proto::{DamageSource, Fx, IVec2, PlayerId, SimEvent, TickInput, Vec2Fx};
use tt_sim::turn::TeamSetup;
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn ground(t: &mut Terrain, x0: i32, x1: i32, y: i32) {
    for x in x0..x1 {
        for yy in y..t.height() as i32 {
            t.set(x, yy, m::SOIL);
        }
    }
}

fn world(content: &Content, t: Terrain, moles: &[IVec2]) -> World {
    let mut t = t;
    t.finish_tick();
    let mut w = World::with_terrain(7, content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: (moles.len() / 2) as u8,
    });
    w.setup_match(&teams, moles, Fx::from_int(100)).unwrap();
    w.rules.trees = 0;
    for _ in 0..60 {
        w.step(&TickInput::empty(w.tick, 2), content);
        w.events.drain().for_each(drop);
    }
    w
}

fn blast(w: &mut World, content: &Content, at: IVec2) {
    let bazooka = content.weapons.id_of("bazooka").unwrap();
    let spec = content
        .weapons
        .get(bazooka)
        .unwrap()
        .effects
        .iter()
        .find_map(|e| match e {
            EffectSpec::Explosion(x) => Some(x.clone()),
            _ => None,
        })
        .unwrap();
    // A small blast: enough to cut a chain or breach a wall.
    let mut spec = spec;
    spec.terrain_radius_px = Fx::from_int(12);
    spec.radius_px = Fx::from_int(12);
    spec.damage = Fx::ZERO;
    tt_sim::projectile::explode(
        w,
        Vec2Fx::from_ints(at.x, at.y),
        &spec,
        DamageSource::Weapon {
            weapon: bazooka,
            by: None,
        },
        None,
    );
}

#[test]
fn a_cut_chain_drops_the_boulder_on_the_mole_below() {
    let content = tt_content::load::workspace_content();
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 400);
    // A shelf jutting from a pillar, with the boulder hanging under its tip.
    for x in 300..340 {
        for y in 150..400 {
            t.set(x, y, m::ROCK);
        }
    }
    for x in 340..560 {
        for y in 150..175 {
            t.set(x, y, m::ROCK);
        }
    }
    let at = hang_boulder(&mut t, 520, 174, 20, 14);
    let mut w = world(&content, t, &[IVec2::new(520, 399), IVec2::new(900, 399)]);
    let before: Fx = w.worms.iter().map(|(_, wm)| wm.health).sum();
    blast(&mut w, &content, IVec2::new(520, 184));
    let mut crushed = false;
    for _ in 0..300 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        for e in w.events.drain() {
            if let SimEvent::Damaged {
                source: DamageSource::Crush,
                ..
            } = e
            {
                crushed = true;
            }
        }
    }
    assert!(crushed, "the boulder fell on the mole");
    let after: Fx = w.worms.iter().map(|(_, wm)| wm.health).sum();
    assert!(after < before);
    assert_ne!(
        w.terrain.material_at(at.x, at.y),
        m::ROCK,
        "the boulder left its chain"
    );
}

#[test]
fn a_breached_dam_floods_the_valley() {
    let content = tt_content::load::workspace_content();
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    // A shelf at y 300 over x 400.. with a high bank at x 700; a valley at y 420 below.
    ground(&mut t, 0, 400, 420);
    ground(&mut t, 400, 1024, 300);
    ground(&mut t, 700, 1024, 250);
    let dam = build_dam(&mut t, 400, 1, 276, 10, 290, m::WOOD);
    let mut w = world(&content, t, &[IVec2::new(150, 419), IVec2::new(800, 249)]);
    let valley_water = |w: &World| {
        (40..390)
            .filter(|&x| w.terrain.material_at(x, 418) == m::WATER)
            .count()
    };
    // Held: nothing reaches the valley while the wall stands.
    for _ in 0..240 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        w.events.drain().for_each(drop);
    }
    assert_eq!(valley_water(&w), 0, "the dam holds");
    blast(&mut w, &content, IVec2::new(dam.x, dam.y + 14));
    for _ in 0..1800 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        w.events.drain().for_each(drop);
    }
    assert!(
        valley_water(&w) > 20,
        "water reached the valley: {}",
        valley_water(&w)
    );
}

#[test]
fn one_barrel_sets_off_the_dump() {
    let content = tt_content::load::workspace_content();
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 400);
    let mut w = world(&content, t, &[IVec2::new(100, 399), IVec2::new(900, 399)]);
    let points: Vec<IVec2> = (0..6).map(|k| IVec2::new(470 + k * 12, 399)).collect();
    w.place_barrels(&content, &points);
    for _ in 0..30 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        w.events.drain().for_each(drop);
    }
    assert_eq!(w.objects.len(), 6);
    let mut spec_blast = IVec2::new(470, 392);
    spec_blast.y -= 0;
    let bazooka = content.weapons.id_of("bazooka").unwrap();
    let spec = content
        .weapons
        .get(bazooka)
        .unwrap()
        .effects
        .iter()
        .find_map(|e| match e {
            EffectSpec::Explosion(x) => Some(x.clone()),
            _ => None,
        })
        .unwrap();
    tt_sim::projectile::explode(
        &mut w,
        Vec2Fx::from_ints(spec_blast.x - 14, spec_blast.y),
        &spec,
        DamageSource::Weapon {
            weapon: bazooka,
            by: None,
        },
        None,
    );
    for _ in 0..240 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        w.events.drain().for_each(drop);
    }
    assert_eq!(w.objects.len(), 0, "the whole dump went up");
}

/// A world with one vent at x = 500 on flat ground at y = 400, erupting at the end of the
/// coming turn, and moles at `moles`.
fn vent_world(content: &Content, lava: bool, moles: &[IVec2]) -> (World, IVec2) {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 400);
    let mouth = tt_mapgen::setpieces::build_vent(&mut t, 500, 400);
    let mut w = world(content, t, moles);
    w.vents = tt_sim::vents::VentState::from_points(&[tt_mapgen::setpieces::VentPoint {
        at: mouth,
        lava,
        period: 3,
        first: 1,
    }]);
    (w, mouth)
}

/// Step until the turn ends and the next one starts, collecting events.
fn through_turn_end(w: &mut World, content: &Content) -> Vec<SimEvent> {
    let start = w.turn.turn_number;
    w.turn.turn_ticks_left = 1;
    let mut seen = Vec::new();
    for _ in 0..3000 {
        w.step(&TickInput::empty(w.tick, 2), content);
        seen.extend(w.events.drain());
        if w.turn.turn_number > start && w.active.is_some() {
            break;
        }
    }
    seen
}

#[test]
fn a_geyser_throws_whoever_stands_on_it_and_tells_a_turn_ahead() {
    let content = tt_content::load::workspace_content();
    let moles = [IVec2::new(503, 394), IVec2::new(900, 394)];
    let (mut w, mouth) = vent_world(&content, false, &moles);
    let on = w
        .worms
        .iter()
        .find(|(_, m)| (m.pos.x.floor_int() - 503).abs() < 20)
        .map(|(id, _)| id)
        .expect("a mole by the vent");
    let hp = w.worms.get(on).unwrap().health;
    // Watch the mole rise once the turn ends.
    let start = w.turn.turn_number;
    w.turn.turn_ticks_left = 1;
    let (mut top, mut erupted, mut rumbled) = (i64::MAX, false, false);
    for _ in 0..3000 {
        w.step(&TickInput::empty(w.tick, 2), &content);
        for e in w.events.drain() {
            erupted |= matches!(e, SimEvent::VentErupted { lava: false, .. });
            rumbled |= matches!(e, SimEvent::VentRumbling { .. });
        }
        top = top.min(w.worms.get(on).unwrap().pos.y.floor_int());
        if w.turn.turn_number > start && w.active.is_some() {
            break;
        }
    }
    assert!(erupted, "it erupted at the turn's end");
    assert!(
        top < i64::from(mouth.y) - 100,
        "thrown high: top {top}, mouth {}",
        mouth.y
    );
    // The next turn starts only once the mole is down again, unhurt (a fresh fling).
    let m = w.worms.get(on).unwrap();
    assert_eq!(
        m.motion.mode,
        tt_sim::worm::MovementMode::Walk,
        "landed first"
    );
    assert_eq!(m.health, hp, "a geyser doesn't hurt");
    assert!(!rumbled, "period 3: not due again yet");
    // Two turns later it is due: it rumbles at that turn's start.
    let seen = through_turn_end(&mut w, &content);
    assert!(!seen
        .iter()
        .any(|e| matches!(e, SimEvent::VentRumbling { .. })));
    let seen = through_turn_end(&mut w, &content);
    assert!(seen
        .iter()
        .any(|e| matches!(e, SimEvent::VentRumbling { .. })));
    assert_eq!(w.vents.due().count(), 1);
}

#[test]
fn a_lava_vent_burns_and_pours_lava() {
    let content = tt_content::load::workspace_content();
    let moles = [IVec2::new(497, 394), IVec2::new(900, 394)];
    let (mut w, mouth) = vent_world(&content, true, &moles);
    let total = |w: &World| w.worms.iter().map(|(_, m)| m.health).sum::<Fx>();
    let before = total(&w);
    let seen = through_turn_end(&mut w, &content);
    assert!(seen
        .iter()
        .any(|e| matches!(e, SimEvent::VentErupted { lava: true, .. })));
    assert!(
        total(&w) <= before - Fx::from_int(tt_sim::vents::LAVA_DAMAGE),
        "burned"
    );
    let lava = (mouth.x - 60..mouth.x + 60)
        .flat_map(|x| (mouth.y - 40..mouth.y + 8).map(move |y| (x, y)))
        .filter(|&(x, y)| w.terrain.material_at(x, y) == m::LAVA)
        .count();
    assert!(lava > 40, "lava poured out: {lava}");
}
