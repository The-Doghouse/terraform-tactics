//! Deployables (#692): gear that stays on the map across turns and has to be dealt with.
//! Devices are map objects ([`crate::objects::MapObject`]) placed through `SpawnEntity`,
//! owned by the placer's team, facing the way it faced. Each has health
//! ([`health_of`]): blasts wear it down and at 0 it goes off with its blast weapon (a small
//! wreck), like a barrel. What they do:
//! - **Sentry:** at the end of every turn ([`sentries`], once, before the Reckoning) it
//!   fires one round at the nearest enemy within [`SENTRY_RANGE`] in its cone (60° either
//!   side of its facing) with a clear line of fire: [`SENTRY_DAMAGE`] HP, no knockback, so
//!   it never holds a turn. It's drawn as a `SimEvent::Ray`, so it looks and sounds like a
//!   gun.
//! - **Dome:** a shield bubble [`DOME_RADIUS`] round it. A blast from outside it does half
//!   damage and half knockback to moles inside it ([`dome_scale`]). It doesn't move.
//! - **Launch pad:** a mole walking onto it is flung high the way it faces
//!   ([`PAD_KICK`]; the first touch down is free of fall damage, as after a blast).
//! - **Beacon:** the next crate drop is certain (if the scheme drops crates at all) and
//!   lands on it; the beacon is used up ([`beacon_column`]).
//! - **Decoy:** a homing shot from an enemy of its team locks on to the nearest decoy
//!   within [`DECOY_PULL`] of its target instead ([`decoy_for`]).

use crate::objects::MapObject;
use crate::World;
use alloc::vec::Vec;
use tt_content::weapon::EntityKind;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, IVec2, ObjectId, RayEnd, SimEvent, TeamId, WormId};

/// How far a sentry sees, px.
pub const SENTRY_RANGE: Fx = Fx::from_int(220);
/// A sentry round, HP.
pub const SENTRY_DAMAGE: Fx = Fx::from_int(12);
/// The cone a sentry covers: the cosine of its half-angle (60°).
pub const SENTRY_CONE_COS: Fx = Fx::HALF;
/// A dome's shield, px from its centre.
pub const DOME_RADIUS: Fx = Fx::from_int(30);
/// A launch pad's fling, px/tick (x along the mole's facing).
pub const PAD_KICK: (Fx, Fx) = (Fx::from_raw(7i64 << 30), Fx::from_int(-7)); // (1.75, -7)
/// Ticks a launch pad rests after flinging someone.
pub const PAD_COOLDOWN: u32 = 30;
/// How close a homing shot's target must be to a decoy for it to be drawn off, px.
pub const DECOY_PULL: Fx = Fx::from_int(200);

/// Is `kind` a device (not a mine or barrel)?
pub fn is_device(kind: EntityKind) -> bool {
    !matches!(kind, EntityKind::Mine | EntityKind::Barrel)
}

/// A device's health, HP of blast damage.
pub fn health_of(kind: EntityKind) -> Fx {
    Fx::from_int(match kind {
        EntityKind::Sentry => 40,
        EntityKind::Dome => 70,
        EntityKind::LaunchPad => 35,
        EntityKind::Beacon => 20,
        EntityKind::Decoy => 30,
        EntityKind::Mine | EntityKind::Barrel => 15,
    })
}

/// The team owning a device, from the mole that placed it.
pub fn owner_team(world: &World, o: &MapObject) -> Option<TeamId> {
    o.owner.and_then(|w| world.worms.get(w)).map(|w| w.team)
}

/// Is mole `w` an enemy of device `o` (no owner: everyone is)?
fn enemy(world: &World, o: &MapObject, team: TeamId) -> bool {
    owner_team(world, o) != Some(team)
}

/// End of turn: every sentry fires once, in index order, at the nearest enemy in its cone
/// with a clear line of fire.
pub fn sentries(world: &mut World) {
    let r = world.rules.movement.radius;
    let ids: Vec<ObjectId> = world
        .objects
        .iter()
        .filter(|(_, o)| o.kind == EntityKind::Sentry && o.resting)
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let Some(o) = world.objects.get(id).cloned() else {
            continue;
        };
        let muzzle = o.pos - Vec2Fx::from_ints(0, 4);
        let facing = Fx::from_int(i32::from(o.facing.signum()));
        let facing = if facing.is_zero() { Fx::ONE } else { facing };
        let mut best: Option<(Fx, WormId, Vec2Fx)> = None;
        for (wid, w) in world.worms.iter() {
            if !w.is_alive() || !enemy(world, &o, w.team) {
                continue;
            }
            let d = w.pos - muzzle;
            let len = d.length();
            if len > SENTRY_RANGE + r || len.is_zero() {
                continue;
            }
            if d.x * facing < len * SENTRY_CONE_COS {
                continue;
            }
            let a = IVec2::new(muzzle.x.floor_int() as i32, muzzle.y.floor_int() as i32);
            let b = IVec2::new(w.pos.x.floor_int() as i32, w.pos.y.floor_int() as i32);
            if world.terrain.first_solid_along(a, b).is_some() {
                continue;
            }
            if best.is_none_or(|(l, ..)| len < l) {
                best = Some((len, wid, w.pos));
            }
        }
        let Some((_, wid, at)) = best else {
            continue;
        };
        let weapon = o.weapon.unwrap_or(o.blast);
        world
            .events
            .push(SimEvent::SentryFired { id, from: muzzle });
        world.events.push(SimEvent::Ray {
            weapon,
            from: muzzle,
            to: at,
            end: RayEnd::Worm(wid),
        });
        let source = DamageSource::Weapon {
            weapon,
            by: o.owner,
        };
        let dmg = (SENTRY_DAMAGE * world.damage_scale(source, wid)).round();
        if let Some(w) = world.worms.get_mut(wid) {
            crate::worm::damage(w, wid, dmg, source, &mut world.events);
        }
        if let Some(s) = world.objects.get_mut(id) {
            // It turns to the way it fired.
            s.facing = if at.x < o.pos.x { -1 } else { 1 };
        }
    }
}

/// The share of a blast from `at` that reaches a mole at `pos`: half inside a dome the
/// blast is outside of, else all of it.
pub fn dome_scale(domes: &[Vec2Fx], at: Vec2Fx, pos: Vec2Fx) -> Fx {
    let shielded = domes
        .iter()
        .any(|d| (pos - *d).length() <= DOME_RADIUS && (at - *d).length() > DOME_RADIUS);
    if shielded {
        Fx::HALF
    } else {
        Fx::ONE
    }
}

/// Every standing dome's centre.
pub fn domes(world: &World) -> Vec<Vec2Fx> {
    world
        .objects
        .iter()
        .filter(|(_, o)| o.kind == EntityKind::Dome)
        .map(|(_, o)| o.pos)
        .collect()
}

/// A launch pad's tick: fling the first mole (index order) standing on it.
pub(crate) fn pad(world: &mut World, id: ObjectId, o: &mut MapObject) {
    if o.cooldown > 0 {
        o.cooldown -= 1;
        return;
    }
    if !o.resting {
        return;
    }
    let r = world.rules.movement.radius;
    let top = o.pos - Vec2Fx::new(Fx::ZERO, crate::objects::RADIUS);
    let hit = world.worms.iter().find_map(|(wid, w)| {
        let feet = w.pos + Vec2Fx::new(Fx::ZERO, r);
        // Moles walk through objects, so a mole on the pad stands on the ground at its
        // base, its feet within the plate's width.
        let base = top + Vec2Fx::new(Fx::ZERO, crate::objects::RADIUS * 2);
        let on = (feet.x - base.x).abs() <= Fx::from_int(7)
            && (feet.y - base.y).abs() <= Fx::from_int(4);
        (w.is_present() && w.motion.mode == crate::worm::MovementMode::Walk && on).then_some(wid)
    });
    let Some(wid) = hit else {
        return;
    };
    if let Some(w) = world.worms.get_mut(wid) {
        let dir = Fx::from_int(w.motion.facing.sign());
        w.pos.y -= Fx::from_int(2);
        crate::worm::knock(w, Vec2Fx::new(PAD_KICK.0 * dir, PAD_KICK.1));
        o.cooldown = PAD_COOLDOWN;
        world.events.push(SimEvent::Launched {
            id,
            worm: wid,
            pos: top,
        });
    }
}

/// The crate drop's column if a beacon calls it: the first beacon's (used up, with
/// `SimEvent::BeaconCalled`), else `None`.
pub fn beacon_column(world: &mut World) -> Option<(i32, i32)> {
    let (id, pos) = world
        .objects
        .iter()
        .find(|(_, o)| o.kind == EntityKind::Beacon && o.resting)
        .map(|(id, o)| (id, o.pos))?;
    world.objects.remove(id);
    world.events.push(SimEvent::BeaconCalled { pos });
    Some((pos.x.floor_int() as i32, pos.y.floor_int() as i32))
}

/// Is there a beacon waiting for a crate?
pub fn beacon_waiting(world: &World) -> bool {
    world
        .objects
        .iter()
        .any(|(_, o)| o.kind == EntityKind::Beacon && o.resting)
}

/// Where a homing shot fired by `shooter` at `target` locks on instead: the nearest decoy
/// of an enemy team within [`DECOY_PULL`] of the target.
pub fn decoy_for(world: &World, shooter: Option<WormId>, target: Vec2Fx) -> Option<Vec2Fx> {
    let team = shooter.and_then(|s| world.worms.get(s)).map(|w| w.team);
    world
        .objects
        .iter()
        .filter(|(_, o)| o.kind == EntityKind::Decoy)
        .filter(|(_, o)| team.is_none() || owner_team(world, o) != team)
        .map(|(_, o)| ((o.pos - target).length(), o.pos))
        .filter(|(d, _)| *d <= DECOY_PULL)
        .min_by_key(|(d, _)| *d)
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::EffectCtx;
    use crate::turn::TeamSetup;
    use tt_content::Content;
    use tt_proto::{PlayerId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    /// Flat soil at y 300, one mole per team: team 0 at x 200, team 1 at x 400.
    fn setup() -> (Content, World) {
        let c = tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("scheme");
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        let mut w = World::with_terrain(4, &c, t);
        w.rules.env.enabled = false;
        w.rules.leaders.clear();
        w.rules.pipes = 0;
        w.rules.trees = 0;
        let teams = [0, 1].map(|p| TeamSetup {
            player: PlayerId(p),
            worms: 1,
        });
        w.setup_match(
            &teams,
            &[IVec2::new(200, 299), IVec2::new(400, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        w.objects = Default::default();
        w.crates = Default::default();
        for (team, x) in [(0, 200), (1, 400)] {
            let id = w.teams[team].worms[0];
            if let Some(m) = w.worms.get_mut(id) {
                m.pos = Vec2Fx::from_ints(x, 295);
            }
        }
        (c, w)
    }

    /// Place a `kind` device for team `team`'s mole at `x`, facing `facing`, at rest.
    fn place(
        c: &Content,
        w: &mut World,
        kind: EntityKind,
        team: usize,
        x: i32,
        facing: i8,
    ) -> ObjectId {
        let blast = c.weapons.id_of("device_blast").expect("device_blast");
        let id = w.spawn_object(
            kind,
            Vec2Fx::from_ints(x, 295),
            Vec2Fx::ZERO,
            blast,
            true,
            None,
        );
        let owner = w.teams[team].worms[0];
        let o = w.objects.get_mut(id).expect("device");
        o.owner = Some(owner);
        o.facing = facing;
        o.resting = true;
        id
    }

    fn health(w: &World, team: usize) -> Fx {
        w.worms.get(w.teams[team].worms[0]).expect("mole").health
    }

    #[test]
    fn a_sentry_shoots_the_nearest_enemy_in_its_cone_and_never_a_friend() {
        let (c, mut w) = setup();
        // Facing away from the enemy: nothing.
        let s = place(&c, &mut w, EntityKind::Sentry, 0, 260, -1);
        sentries(&mut w);
        assert_eq!(health(&w, 1), Fx::from_int(100), "behind it");
        // Facing it: one round.
        w.objects.get_mut(s).expect("s").facing = 1;
        sentries(&mut w);
        assert_eq!(health(&w, 1), Fx::from_int(100) - SENTRY_DAMAGE);
        assert_eq!(health(&w, 0), Fx::from_int(100), "its own team is safe");
        let rays = w
            .events
            .drain()
            .filter(|e| {
                matches!(
                    e,
                    SimEvent::Ray {
                        end: RayEnd::Worm(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(rays, 1, "drawn as a round");
        // A wall in the way blocks it.
        for y in 250..300 {
            for x in 320..330 {
                w.terrain.set(x, y, m::ROCK);
            }
        }
        sentries(&mut w);
        assert_eq!(
            health(&w, 1),
            Fx::from_int(100) - SENTRY_DAMAGE,
            "no line of fire"
        );
    }

    #[test]
    fn sentries_fire_once_as_each_turn_ends() {
        let (c, mut w) = setup();
        place(&c, &mut w, EntityKind::Sentry, 0, 260, 1);
        w.step(&TickInput::empty(w.tick, 2), &c);
        let start = w.turn.turn_number;
        assert_eq!(start, 1);
        let mut fired = 0;
        for _ in 0..(60 * 240) {
            w.step(&TickInput::empty(w.tick, 2), &c);
            let n = w
                .events
                .drain()
                .filter(|e| matches!(e, SimEvent::SentryFired { .. }))
                .count();
            fired += n;
            if w.turn.turn_number >= start + 2 {
                break;
            }
        }
        assert!(w.turn.turn_number >= start + 2, "turns pass");
        assert_eq!(fired, 2, "once a turn's end");
    }

    #[test]
    fn a_dome_halves_a_blast_from_outside_on_the_moles_inside() {
        let (c, mut w) = setup();
        let bz = c.weapons.id_of("bazooka").expect("bazooka");
        let ctx = EffectCtx {
            weapon: bz,
            owner: None,
            dir: Vec2Fx::ZERO,
            immune: None,
        };
        // Same blast beside each mole; only team 0's is in a dome.
        let d = place(&c, &mut w, EntityKind::Dome, 0, 200, 1);
        crate::effects::run(&mut w, &c, &ctx, Vec2Fx::from_ints(160, 296));
        crate::effects::run(&mut w, &c, &ctx, Vec2Fx::from_ints(360, 296));
        let (a, b) = (
            Fx::from_int(100) - health(&w, 0),
            Fx::from_int(100) - health(&w, 1),
        );
        assert!(b > Fx::ZERO);
        assert!((a * 2 - b).abs() <= Fx::from_int(2), "half: {a:?} vs {b:?}");
        let dome = w.objects.get(d).expect("dome");
        assert!(
            dome.health < health_of(EntityKind::Dome),
            "it took the hit too"
        );
        assert_eq!(dome.vel, Vec2Fx::ZERO, "and stayed put");
    }

    #[test]
    fn devices_wear_out_and_go_off() {
        let (c, mut w) = setup();
        let s = place(&c, &mut w, EntityKind::Sentry, 0, 600, 1);
        let bz = c.weapons.id_of("bazooka").expect("bazooka");
        let ctx = EffectCtx {
            weapon: bz,
            owner: None,
            dir: Vec2Fx::ZERO,
            immune: None,
        };
        crate::effects::run(&mut w, &c, &ctx, Vec2Fx::from_ints(600, 292));
        for _ in 0..30 {
            w.step(&TickInput::empty(w.tick, 2), &c);
        }
        assert!(w.objects.get(s).is_none(), "a direct hit wrecks it");
    }

    #[test]
    fn a_launch_pad_flings_whoever_steps_on_it() {
        let (c, mut w) = setup();
        let pad = place(&c, &mut w, EntityKind::LaunchPad, 0, 400, 1);
        let mole = w.teams[1].worms[0];
        for _ in 0..3 {
            w.step(&TickInput::empty(w.tick, 2), &c);
        }
        let launched = w
            .events
            .drain()
            .any(|e| matches!(e, SimEvent::Launched { id, worm, .. } if id == pad && worm == mole));
        assert!(launched);
        let m = w.worms.get(mole).expect("mole");
        assert!(m.vel.y < Fx::from_int(-5), "flung up: {:?}", m.vel);
        // It lands unhurt (the first touch after a fling is free).
        for _ in 0..400 {
            w.step(&TickInput::empty(w.tick, 2), &c);
        }
        assert_eq!(health(&w, 1), Fx::from_int(100));
    }

    #[test]
    fn a_beacon_calls_the_next_crate_down_on_itself() {
        let (c, mut w) = setup();
        w.rules.crates.rate = Fx::from_ratio(1, 1000);
        place(&c, &mut w, EntityKind::Beacon, 0, 700, 1);
        crate::crates::drop_phase(&mut w);
        let (_, cr) = w.crates.iter().next().expect("a certain drop");
        assert!((cr.pos.x - Fx::from_int(700)).abs() < Fx::from_int(2));
        assert!(!beacon_waiting(&w), "used up");
    }

    #[test]
    fn a_decoy_draws_enemy_homing_shots_only() {
        let (c, mut w) = setup();
        place(&c, &mut w, EntityKind::Decoy, 1, 500, 1);
        let enemy = Some(w.teams[0].worms[0]);
        let friend = Some(w.teams[1].worms[0]);
        let target = Vec2Fx::from_ints(400, 295);
        assert_eq!(
            decoy_for(&w, enemy, target),
            Some(Vec2Fx::from_ints(500, 295))
        );
        assert_eq!(decoy_for(&w, friend, target), None);
        assert_eq!(
            decoy_for(&w, enemy, Vec2Fx::from_ints(100, 295)),
            None,
            "too far"
        );
    }
}
