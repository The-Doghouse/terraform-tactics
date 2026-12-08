//! Falling terrain hurts (#520): a body of debris cut loose by a blast crushes the moles it
//! falls on, sets off the mines and barrels it hits, and splashes when it falls into the sea.
//!
//! Runs once a tick just before [`tt_terrain::Terrain::step_debris`], on each body's sweep
//! for the tick ahead: its pixels from where it is down to where it will be.

use crate::entities::Worm;
use crate::world::World;
use alloc::vec::Vec;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, SimEvent};
use tt_terrain::{DebrisConfig, FallingDebris};

/// Slowest fall that hurts, px/tick: a slab settling a few pixels doesn't.
pub const CRUSH_MIN_SPEED: Fx = Fx::from_int(2);
/// Damage per px/tick of fall per √pixel of the body, ÷ this: a 40 × 40 slab at 4 px/tick
/// deals about 26 HP, a 10 × 10 clod at 3 px/tick about 5.
const CRUSH_DIVISOR: i32 = 6;
/// Most one crush deals.
pub const CRUSH_MAX_HP: i32 = 50;
/// Ticks a crushed mole can't be crushed again (it is thrown clear meanwhile): one
/// rockfall, pieces and all, crushes it once.
pub const CRUSH_COOLDOWN: u8 = 90;
/// Ticks of fall a body is checked ahead for moles in its way.
const LOOKAHEAD_TICKS: i32 = 5;
/// Fastest a crush throws a mole sideways, px/tick.
const KICK_MAX: i32 = 7;

/// The fall speed `d` will move at this tick.
fn next_speed(d: &FallingDebris, cfg: &DebrisConfig) -> Fx {
    (d.velocity_y() + cfg.gravity).min(cfg.max_fall_speed)
}

/// Whether `d`, moved down by 0..=`drop` px, has a pixel within `r` of `at`.
fn sweeps(d: &FallingDebris, at: Vec2Fx, r: Fx, drop: i32) -> bool {
    let tl = d.top_left();
    let (cx, cy) = (at.x.floor_int() as i32, at.y.floor_int() as i32);
    let ri = r.ceil_int() as i32;
    let r2 = (ri * ri) as i64;
    for y in cy - ri..=cy + ri {
        for x in cx - ri..=cx + ri {
            let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
            if dx * dx + dy * dy > r2 {
                continue;
            }
            let lx = x - tl.x;
            if lx < 0 || lx >= d.width() as i32 {
                continue;
            }
            // Rows of the body that pass over (x, y) during the drop.
            let hi = y - tl.y;
            let lo = hi - drop;
            for ly in lo.max(0)..=hi.min(d.height() as i32 - 1) {
                if d.material_at(lx as u32, ly as u32).0 != 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// Damage a body of `pixels` px falling at `speed` deals.
pub fn crush_damage(pixels: u32, speed: Fx) -> Fx {
    let mass = Fx::from_int(pixels as i32).sqrt();
    (speed * mass / CRUSH_DIVISOR).min(Fx::from_int(CRUSH_MAX_HP))
}

/// One tick of crushing, before the debris moves.
pub(crate) fn step(world: &mut World, cfg: &DebrisConfig) {
    for (_, w) in world.worms.iter_mut() {
        w.crush_cd = w.crush_cd.saturating_sub(1);
    }
    if world.terrain.debris().is_empty() {
        return;
    }
    let r = world.rules.movement.radius;
    let sea = world.terrain.water_level;
    let ids: Vec<_> = world.worms.iter().map(|(id, _)| id).collect();
    let objs: Vec<_> = world.objects.iter().map(|(id, o)| (id, o.pos)).collect();
    let mut triggers = Vec::new();
    for d in world.terrain.debris() {
        let v = next_speed(d, cfg);
        // Where it will be a few ticks on, so a mole is thrown clear as it arrives rather
        // than buried in it.
        let drop = (v * LOOKAHEAD_TICKS).ceil_int() as i32;
        // Into the sea: the body's bottom crosses the water line this tick.
        let bottom = d.position().y + Fx::from_int(d.height() as i32);
        if bottom < sea && bottom + v >= sea {
            let mass = Fx::from_int(d.pixel_count() as i32).sqrt();
            world.events.push(SimEvent::Splash {
                pos: Vec2Fx::new(Fx::from_int(d.top_left().x + d.width() as i32 / 2), sea),
                strength: (mass / 40).clamp(Fx::from_ratio(3, 10), Fx::ONE),
            });
        }
        if v < CRUSH_MIN_SPEED {
            continue;
        }
        let left = Fx::from_int(d.top_left().x);
        let span = (left, left + Fx::from_int(d.width() as i32));
        let hurt = crush_damage(d.pixel_count(), v);
        for &id in &ids {
            let Some(w) = world.worms.get_mut(id) else {
                continue;
            };
            if w.crush_cd > 0 || !w.is_present() || !sweeps(d, w.pos, r, drop) {
                continue;
            }
            crush(w, id, hurt, v, span, r, &mut world.events);
        }
        for &(id, at) in &objs {
            if sweeps(d, at, crate::objects::RADIUS, drop) {
                triggers.push(id);
            }
        }
    }
    for id in triggers {
        world.trigger_object(id);
    }
}

/// Crush `w`: hurt it and throw it clear, sideways away from the body's middle.
fn crush(
    w: &mut Worm,
    id: tt_proto::WormId,
    hurt: Fx,
    speed: Fx,
    (left, right): (Fx, Fx),
    r: Fx,
    events: &mut crate::world::EventQueue,
) {
    w.crush_cd = CRUSH_COOLDOWN;
    // Out by the nearer side, fast enough to clear it before the body comes down.
    let (to_left, to_right) = (w.pos.x - left + r, right - w.pos.x + r);
    let (dir, gap) = if to_left < to_right {
        (-Fx::ONE, to_left)
    } else {
        (Fx::ONE, to_right)
    };
    let out = (Fx::from_ratio(3, 2) + speed / 2)
        .max(gap / (LOOKAHEAD_TICKS - 1))
        .min(Fx::from_int(KICK_MAX));
    let kick = Vec2Fx::new(dir * out, -Fx::ONE);
    crate::worm::knock(w, kick);
    events.push(SimEvent::Bumped {
        worm: id,
        pos: w.pos,
        speed: kick.length(),
    });
    crate::worm::damage(w, id, hurt, DamageSource::Crush, events);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Content;
    use tt_proto::{IVec2, TeamId};
    use tt_terrain::{materials, AffectedRegion, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("scheme")
    }

    /// Flat ground at y = 400 (sea at `sea`), a mole standing at x = 300 and a `w` × `h`
    /// slab of rock floating with its bottom at y = 300 over x = 300, cut loose.
    fn slab_world(c: &Content, w: i32, h: i32, sea: i32) -> (World, tt_proto::WormId) {
        let mut t = Terrain::new(1024, 600, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 400..600 {
                t.set(x, y, materials::SOIL);
            }
        }
        for x in 300 - w / 2..300 + w / 2 {
            for y in 300 - h..300 {
                t.set(x, y, materials::ROCK);
            }
        }
        t.water_level = Fx::from_int(sea);
        t.finish_tick();
        let mut world = World::with_terrain(1, c, t);
        let r = world.rules.movement.radius;
        let mole = world.spawn_worm(TeamId(0), IVec2::new(300, 399), Fx::from_int(100));
        if let Some(m) = world.worms.get_mut(mole) {
            m.pos.y = Fx::from_int(400) - r;
            m.motion.mode = crate::worm::MovementMode::Walk;
        }
        world.terrain.detach_islands(
            AffectedRegion {
                min: IVec2::new(0, 0),
                max: IVec2::new(1024, 600),
                changed: 1,
            },
            &DebrisConfig::default(),
        );
        assert_eq!(world.terrain.debris().len(), 1, "the slab is falling");
        (world, mole)
    }

    fn run(world: &mut World, c: &Content, ticks: u32) -> Vec<SimEvent> {
        let mut ev = Vec::new();
        for _ in 0..ticks {
            world.step(&tt_proto::TickInput::empty(world.tick, 1), c);
            ev.extend(world.events.drain());
        }
        ev
    }

    #[test]
    fn a_falling_slab_crushes_and_throws_the_mole_under_it() {
        let c = content();
        let (mut world, mole) = slab_world(&c, 40, 30, 590);
        // (It shatters on the ground; the pieces take a while to settle.)
        let ev = run(&mut world, &c, 400);
        let hurt: u32 = ev
            .iter()
            .filter_map(|e| match e {
                SimEvent::Damaged {
                    worm,
                    amount,
                    source: DamageSource::Crush,
                } if *worm == mole => Some(*amount as u32),
                _ => None,
            })
            .sum();
        assert!((10..=50).contains(&hurt), "crushed once, hard: {hurt}");
        let m = world.worms.get(mole).expect("mole");
        assert!(
            (m.pos.x - Fx::from_int(300)).abs() > Fx::from_int(20),
            "thrown clear: {:?}",
            m.pos.x
        );
        assert!(world.terrain.debris().is_empty(), "the slab landed");
    }

    #[test]
    fn a_crumb_doesnt_hurt_and_a_slab_in_the_sea_splashes() {
        let c = content();
        // A 4 × 4 crumb hurts for at most a few HP; mostly it's thrown aside.
        assert!(crush_damage(16, Fx::from_int(4)) < Fx::from_int(4));
        assert_eq!(
            crush_damage(100_000, Fx::from_int(8)),
            Fx::from_int(CRUSH_MAX_HP)
        );
        // Sea at 350, above the ground: the slab splashes on its way down.
        let (mut world, _) = slab_world(&c, 40, 30, 350);
        let ev = run(&mut world, &c, 60);
        // (The mole, standing under the sea, drowns with a splash of its own.)
        let splash = ev.iter().find_map(|e| match e {
            SimEvent::Splash { pos, strength } if pos.y == Fx::from_int(350) => {
                Some((*pos, *strength))
            }
            _ => None,
        });
        let (pos, strength) = splash.expect("a splash");
        assert_eq!(pos.y, Fx::from_int(350));
        assert!(strength >= Fx::from_ratio(3, 10), "{strength:?}");
    }

    #[test]
    fn a_falling_slab_sets_off_the_mine_it_lands_on() {
        let c = content();
        let (mut world, mole) = slab_world(&c, 40, 30, 590);
        // Move the mole away; put a mine under the slab.
        if let Some(m) = world.worms.get_mut(mole) {
            m.pos.x = Fx::from_int(800);
        }
        let blast = c.weapons.id_of("mine_blast");
        let id = world.spawn_object(
            tt_content::weapon::EntityKind::Mine,
            Vec2Fx::from_ints(300, 395),
            Vec2Fx::ZERO,
            blast.expect("mine_blast"),
            true,
            None,
        );
        if let Some(o) = world.objects.get_mut(id) {
            o.resting = true;
        }
        let ev = run(&mut world, &c, 60);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::MineTriggered { .. })));
    }
}
