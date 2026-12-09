//! Lingering hazards weapons leave behind (#524): gas clouds and gravity wells.
//!
//! - A **cloud** ([`Cloud`]) drifts with the wind. Every tick it poisons the moles inside it
//!   (never past its own dose), and at every turn's end it hurts each of them and thins: its
//!   reach shrinks by an equal share until it's gone after `turns` turns.
//! - A **well** ([`Well`]) pulls moles, objects, rounds and flames toward its centre for its
//!   ticks, harder the nearer they are, then collapses, running its blast weapon's effects
//!   there. A well holds the turn (`World::is_quiet`) while it pulls.
//!
//! Both live in [`HazardState`] on the world, in the checksum. Clouds never hold a turn.

use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::weapon::{AttractSpec, CloudSpec};
use tt_fixed::Vec2Fx;
use tt_proto::{DamageSource, Fx, SimEvent, WeaponId, WormId};

use crate::effects::EffectCtx;
use crate::world::World;
use crate::Content;

/// Most clouds alive at once; past it the oldest goes.
pub const MAX_CLOUDS: usize = 8;
/// Most wells pulling at once; past it the oldest collapses early.
pub const MAX_WELLS: usize = 4;
/// Fastest a well drags anything, px/tick: it pulls, it doesn't fire.
pub const WELL_MAX_SPEED: Fx = Fx::from_int(6);

/// A drifting gas cloud.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cloud {
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Reach when laid, px.
    pub radius0: Fx,
    /// Poison a mole inside catches, HP per turn.
    pub poison: Fx,
    /// Damage at each turn's end to each mole inside, HP.
    pub damage: Fx,
    /// Turns it lingers in all.
    pub turns: u32,
    /// Turns still to go.
    pub left: u32,
    /// Drift at full wind, px/tick.
    pub drift: Fx,
    /// The weapon that laid it, credited for its damage.
    pub weapon: WeaponId,
    /// Who laid it.
    pub by: Option<WormId>,
}

impl Cloud {
    /// Its reach now: it thins by an equal share each turn.
    pub fn radius(&self) -> Fx {
        if self.turns == 0 {
            return Fx::ZERO;
        }
        self.radius0 * Fx::from_ratio(self.left as i64 + 1, self.turns as i64 + 1)
    }
}

/// A gravity well.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Well {
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Reach, px.
    pub radius: Fx,
    /// Pull at the centre, px/tick².
    pub strength: Fx,
    /// Ticks it still pulls.
    pub left: u32,
    /// Its whole life, ticks.
    pub ticks: u32,
    /// The weapon whose effects run where it collapses.
    pub blast: Option<WeaponId>,
    /// Who made it, credited for the collapse.
    pub by: Option<WormId>,
}

/// The world's lingering hazards.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HazardState {
    /// Gas clouds, oldest first.
    pub clouds: Vec<Cloud>,
    /// Gravity wells, oldest first.
    pub wells: Vec<Well>,
}

/// Lay a cloud at `at` (the `Cloud` effect).
pub fn lay_cloud(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, s: &CloudSpec<Fx>) {
    if world.hazards.clouds.len() >= MAX_CLOUDS {
        world.hazards.clouds.remove(0);
    }
    let turns = s.turns.max(1);
    world.hazards.clouds.push(Cloud {
        pos: at,
        radius0: s.radius_px,
        poison: s.poison,
        damage: s.damage,
        turns,
        left: turns,
        drift: s.drift,
        weapon: ctx.weapon,
        by: ctx.owner,
    });
    world.events.push(SimEvent::CloudLaid {
        pos: at,
        radius: s.radius_px,
    });
    poison_inside(world);
}

/// Open a well at `at` (the `Attract` effect).
pub fn open_well(
    world: &mut World,
    content: &Content,
    ctx: &EffectCtx,
    at: Vec2Fx,
    s: &AttractSpec<Fx>,
) {
    if world.hazards.wells.len() >= MAX_WELLS {
        let old = world.hazards.wells.remove(0);
        collapse(world, content, &old);
    }
    let ticks = s.ticks.max(1);
    world.hazards.wells.push(Well {
        pos: at,
        radius: s.radius_px,
        strength: s.strength,
        left: ticks,
        ticks,
        blast: s.blast.as_deref().and_then(|b| content.weapons.id_of(b)),
        by: ctx.owner,
    });
    world.events.push(SimEvent::WellOpened {
        pos: at,
        radius: s.radius_px,
        ticks,
    });
}

/// One tick: clouds drift and poison, wells pull, and spent wells collapse.
pub fn step(world: &mut World, content: &Content) {
    if !world.hazards.clouds.is_empty() {
        let wind = world.wind.current;
        for c in &mut world.hazards.clouds {
            c.pos.x += wind * c.drift;
        }
        poison_inside(world);
    }
    if world.hazards.wells.is_empty() {
        return;
    }
    let wells = world.hazards.wells.clone();
    for w in &wells {
        pull(world, w);
    }
    let mut spent = Vec::new();
    world.hazards.wells.retain_mut(|w| {
        w.left = w.left.saturating_sub(1);
        if w.left == 0 {
            spent.push(w.clone());
            false
        } else {
            true
        }
    });
    for w in &spent {
        collapse(world, content, w);
    }
}

/// At a turn's end: every cloud hurts the living moles inside it, then thins, and the spent
/// ones go.
pub fn turn_end(world: &mut World) {
    let clouds = world.hazards.clouds.clone();
    for c in &clouds {
        let r = c.radius();
        let source = DamageSource::Weapon {
            weapon: c.weapon,
            by: c.by,
        };
        let inside: Vec<WormId> = world
            .worms
            .iter()
            .filter(|(_, w)| w.is_alive() && (w.pos - c.pos).length() <= r)
            .map(|(id, _)| id)
            .collect();
        for id in inside {
            if c.damage <= Fx::ZERO {
                continue;
            }
            let dmg = (c.damage * world.damage_scale(source, id)).round();
            if let Some(w) = world.worms.get_mut(id) {
                crate::worm::damage(w, id, dmg, source, &mut world.events);
            }
        }
    }
    for c in &mut world.hazards.clouds {
        c.left = c.left.saturating_sub(1);
    }
    world.hazards.clouds.retain(|c| c.left > 0);
}

/// Whether any well is pulling (they hold the turn).
pub fn pulling(world: &World) -> bool {
    !world.hazards.wells.is_empty()
}

/// Poison the living moles inside a cloud up to its dose.
fn poison_inside(world: &mut World) {
    let rows: Vec<(Vec2Fx, Fx, Fx)> = world
        .hazards
        .clouds
        .iter()
        .map(|c| (c.pos, c.radius(), c.poison))
        .collect();
    for (pos, r, dose) in rows {
        if dose <= Fx::ZERO {
            continue;
        }
        let ids: Vec<WormId> = world
            .worms
            .iter()
            .filter(|(_, w)| w.is_alive() && w.poison < dose && (w.pos - pos).length() <= r)
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            if let Some(w) = world.worms.get_mut(id) {
                w.poison = dose;
                world.events.push(SimEvent::Poisoned {
                    worm: id,
                    per_turn: dose.ceil_int().clamp(0, u16::MAX as i64) as u16,
                });
            }
        }
    }
}

/// The pull toward `w.pos` on a body at `pos`: zero outside the reach, `strength` at the
/// centre, falling off linearly; none within 3 px (so nothing jitters over the centre).
fn accel_at(w: &Well, pos: Vec2Fx) -> Vec2Fx {
    let d = w.pos - pos;
    let len = d.length();
    if len >= w.radius || len < Fx::from_int(3) {
        return Vec2Fx::ZERO;
    }
    let k = w.strength * (Fx::ONE - len / w.radius);
    d.normalize_or_zero() * k
}

/// Cap a velocity at the well's top speed.
fn capped(v: Vec2Fx) -> Vec2Fx {
    let len = v.length();
    if len > WELL_MAX_SPEED {
        v * (WELL_MAX_SPEED / len)
    } else {
        v
    }
}

fn pull(world: &mut World, w: &Well) {
    // Moles, in index order: a mole on the ground is lifted off it.
    let ids: Vec<WormId> = world.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let Some(m) = world.worms.get_mut(id) else {
            continue;
        };
        if !m.is_present()
            || !matches!(
                m.motion.mode,
                crate::worm::MovementMode::Walk | crate::worm::MovementMode::Air
            )
        {
            continue;
        }
        let a = accel_at(w, m.pos);
        if a == Vec2Fx::ZERO {
            continue;
        }
        if m.motion.mode == crate::worm::MovementMode::Walk {
            // Lift it off the ground first, so it can be dragged at all.
            crate::worm::knock(m, Vec2Fx::new(a.x, a.y.min(-Fx::from_ratio(1, 2))));
        } else {
            m.vel = capped(m.vel + a);
            // A well's drag is no blast: the first touch afterwards isn't free.
        }
    }
    for (_, p) in world.projectiles.iter_mut() {
        if p.weather {
            continue;
        }
        let a = accel_at(w, p.pos);
        if a != Vec2Fx::ZERO {
            p.vel = capped(p.vel + a);
            p.resting = false;
            p.stuck = false;
        }
    }
    for (_, o) in world.objects.iter_mut() {
        if crate::devices::is_device(o.kind) {
            continue; // devices are bolted down
        }
        let a = accel_at(w, o.pos);
        if a != Vec2Fx::ZERO {
            o.vel = capped(o.vel + a);
            o.resting = false;
        }
    }
    for (_, f) in world.fires.iter_mut() {
        let a = accel_at(w, f.pos);
        if a != Vec2Fx::ZERO {
            f.vel = capped(f.vel + a);
            f.stuck = false;
        }
    }
}

fn collapse(world: &mut World, content: &Content, w: &Well) {
    world.events.push(SimEvent::WellCollapsed { pos: w.pos });
    if let Some(blast) = w.blast {
        let ctx = EffectCtx {
            weapon: blast,
            owner: w.by,
            dir: Vec2Fx::ZERO,
            immune: None,
        };
        crate::effects::run(world, content, &ctx, w.pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TeamSetup;
    use tt_content::weapon::{BuffKind, BuffSpec, EffectSpec};
    use tt_proto::{IVec2, PlayerId, TickInput};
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

    fn mole(w: &World, team: usize) -> &crate::entities::Worm {
        w.worms.get(w.teams[team].worms[0]).expect("mole")
    }

    fn ctx(c: &Content, w: &World, weapon: &str) -> EffectCtx {
        EffectCtx {
            weapon: c.weapons.id_of(weapon).expect("weapon"),
            owner: Some(w.teams[0].worms[0]),
            dir: Vec2Fx::ZERO,
            immune: None,
        }
    }

    fn effect<'a>(c: &'a Content, weapon: &str, i: usize) -> &'a EffectSpec<Fx> {
        let id = c.weapons.id_of(weapon).expect("weapon");
        &c.weapons.get(id).expect("weapon").effects[i]
    }

    #[test]
    fn a_cloud_poisons_hurts_at_turn_end_drifts_and_thins_away() {
        let (c, mut w) = setup();
        w.wind.current = Fx::ONE;
        let k = ctx(&c, &w, "stink_bomb");
        let EffectSpec::Cloud(s) = effect(&c, "stink_bomb", 1).clone() else {
            panic!("a cloud");
        };
        lay_cloud(&mut w, &k, Vec2Fx::from_ints(400, 290), &s);
        assert_eq!(mole(&w, 1).poison, s.poison, "poisoned on contact");
        assert_eq!(mole(&w, 0).poison, Fx::ZERO, "out of reach");
        let r0 = w.hazards.clouds[0].radius();
        step(&mut w, &c);
        assert!(
            w.hazards.clouds[0].pos.x > Fx::from_int(400),
            "it drifts with the wind"
        );
        turn_end(&mut w);
        assert_eq!(mole(&w, 1).health, Fx::from_int(100) - s.damage);
        assert!(w.hazards.clouds[0].radius() < r0, "it thins");
        for _ in 0..s.turns {
            turn_end(&mut w);
        }
        assert!(w.hazards.clouds.is_empty(), "gone after its turns");
    }

    #[test]
    fn a_well_drags_moles_and_rounds_in_holds_the_turn_then_collapses_with_its_blast() {
        let (c, mut w) = setup();
        let k = ctx(&c, &w, "black_hole");
        let EffectSpec::Attract(s) = effect(&c, "black_hole", 0).clone() else {
            panic!("a well");
        };
        // Between the moles, nearer team 1's.
        open_well(&mut w, &c, &k, Vec2Fx::from_ints(340, 280), &s);
        assert!(pulling(&w));
        assert!(!w.is_quiet(), "a pulling well holds the turn");
        let x0 = mole(&w, 1).pos.x;
        let mut collapsed = false;
        for _ in 0..s.ticks + 5 {
            w.step(&TickInput::empty(w.tick, 2), &c);
            collapsed |= w
                .events
                .drain()
                .any(|e| matches!(e, SimEvent::WellCollapsed { .. }));
            if collapsed {
                break;
            }
        }
        assert!(collapsed, "it collapses");
        assert!(mole(&w, 1).pos.x < x0, "the mole was dragged toward it");
        assert!(!pulling(&w));
        assert!(
            mole(&w, 1).health < Fx::from_int(100),
            "the collapse hurt it"
        );
        assert_eq!(w.diagnostics.saturations, 0);
    }

    #[test]
    fn a_pinball_ricochets_at_full_speed_then_goes_off() {
        let (c, mut w) = setup();
        // Remove the moles' way: it should bounce off the ground, not hit a mole.
        for t in 0..2 {
            let id = w.teams[t].worms[0];
            if let Some(m) = w.worms.get_mut(id) {
                m.pos = Vec2Fx::from_ints(900 + t as i32 * 40, 295);
            }
        }
        let pin = c.weapons.id_of("pinball").expect("pinball");
        let id = w.spawn_projectile(
            &c,
            pin,
            Vec2Fx::from_ints(100, 250),
            Vec2Fx::new(Fx::from_ratio(1, 2), Fx::from_int(4)),
            None,
            Some(6000),
        );
        let mut speeds = Vec::new();
        let mut blew = false;
        for _ in 0..1500 {
            w.step(&TickInput::empty(w.tick, 2), &c);
            for e in w.events.drain() {
                match e {
                    SimEvent::Bounced { id: b, speed, .. } if b == id => speeds.push(speed),
                    SimEvent::Explosion { .. } => blew = true,
                    _ => {}
                }
            }
            if blew {
                break;
            }
        }
        assert_eq!(
            speeds.len(),
            6,
            "six ricochets, then the seventh contact sets it off"
        );
        assert!(blew);
        // Gravity changes its speed between bounces, but no bounce loses any.
        assert!(speeds.iter().all(|s| *s > Fx::from_int(3)), "{speeds:?}");
    }

    #[test]
    fn buffs_steady_the_aim_and_quicken_the_feet_for_the_turn_only() {
        let (c, mut w) = setup();
        let k = ctx(&c, &w, "laser_sight");
        crate::effects::apply(
            &mut w,
            &c,
            &k,
            Vec2Fx::ZERO,
            &EffectSpec::Buff(BuffSpec {
                kind: BuffKind::LaserSight,
            }),
        );
        assert!(w.turn.laser);
        let me = w.teams[0].worms[0];
        assert!(!crate::effects::would_act(
            &w,
            me,
            &EffectSpec::Buff(BuffSpec {
                kind: BuffKind::LaserSight
            })
        ));
        crate::effects::apply(
            &mut w,
            &c,
            &k,
            Vec2Fx::ZERO,
            &EffectSpec::Buff(BuffSpec {
                kind: BuffKind::QuickWalk,
            }),
        );
        assert!(w.turn.quick);
    }
}
