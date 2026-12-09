//! Flames: the `Burn` effect's deterministic fire (CLAUDE.md §7.2, #31).
//!
//! `Burn` scatters flames from the effect point in a fan upwards, with jitter from the `FIRE`
//! stream. Each flame is a sim entity in [`World::fires`]: it falls under gravity, sticks
//! where it lands (terrain, or the top of a worm), and every [`BURN_INTERVAL`] ticks damages
//! each living worm whose edge is within [`BURN_REACH`] px. It burns out after
//! [`FLAME_TICKS`] and goes out in water. While any flame is alive the world is not quiet, so
//! a turn waits for its fire to die down (§4.3).
//!
//! Presentation draws flames from the snapshot (bright HDR sprites plus spark particles);
//! cosmetic flicker uses the presentation RNG, never this state.

use crate::body;
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::weapon::StatusSpec;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, FireId};

/// Flame collision radius, px.
pub const RADIUS: Fx = Fx::from_int(2);

/// A flame burns this long, ticks (3 s).
pub const FLAME_TICKS: u32 = 3 * crate::TICKS_PER_SECOND;

/// Ticks between burns.
pub const BURN_INTERVAL: u32 = 10;

/// A worm whose edge is within this distance of a flame burns, px.
pub const BURN_REACH: Fx = Fx::from_int(5);

/// One flame.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Flame {
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick (0 once stuck).
    pub vel: Vec2Fx,
    /// Stuck to a surface.
    pub stuck: bool,
    /// Ticks left to burn.
    pub ticks_left: u32,
    /// Damage per burn (every [`BURN_INTERVAL`] ticks), HP.
    pub damage: Fx,
    /// Credited source.
    pub source: DamageSource,
    /// Caught from burning wood (#689), not thrown: it burns on between turns and never
    /// holds one.
    #[serde(default)]
    pub spread: bool,
}

/// Scatter flames for a `Burn` effect at `at`. `amount` is HP per second to a worm standing
/// in one flame; the flame count grows with `radius_px` (3..=16).
pub fn ignite(world: &mut World, at: Vec2Fx, spec: &StatusSpec<Fx>, source: DamageSource) {
    let n = (spec.radius_px / 6).round_int().clamp(3, 16);
    let mut rng = world.rng.fork(crate::rng_domains::FIRE);
    let per_burn = spec.amount * BURN_INTERVAL as i32 / crate::TICKS_PER_SECOND as i32;
    let origin = at - Vec2Fx::new(Fx::ZERO, Fx::from_int(3));
    for i in 0..n {
        let t = Fx::from_ratio(2 * i, (n - 1).max(1)) - Fx::ONE;
        let angle = Fx::from_int(90) + Fx::from_int(70) * t + rng.triangular(Fx::from_int(10));
        let speed = Fx::from_int(2) + rng.unit() * 2;
        world.fires.insert(Flame {
            pos: origin,
            vel: crate::firing::aim_dir(angle, 1) * speed,
            stuck: false,
            ticks_left: FLAME_TICKS + rng.below(30) as u32,
            damage: per_burn,
            source,
            spread: false,
        });
    }
}

/// Advance every flame one tick, in index order.
pub(crate) fn step_all(world: &mut World) {
    let ids: Vec<FireId> = world.fires.iter().map(|(id, _)| id).collect();
    let r_worm = world.rules.movement.radius;
    let mut catches = crate::elements::SPREAD_PER_TICK;
    for id in ids {
        let Some(mut f) = world.fires.get(id).cloned() else {
            continue;
        };
        f.ticks_left = f.ticks_left.saturating_sub(1);
        if f.ticks_left == 0 {
            world.fires.remove(id);
            continue;
        }
        if f.stuck && !body::supported(world, f.pos, RADIUS + Fx::ONE) {
            f.stuck = false; // the ground burned/blew away
        }
        if !f.stuck {
            f.vel.y += world.rules.movement.gravity;
            f.vel = f.vel - f.vel / 32; // a little air drag
            f.stuck = body::sweep(world, &mut f.pos, &mut f.vel, RADIUS);
            if f.stuck {
                world
                    .events
                    .push(tt_proto::SimEvent::FireLanded { pos: f.pos });
            }
        }
        let t = &world.terrain;
        if f.pos.y >= t.water_level || f.pos.y > Fx::from_int(t.height() as i32) {
            world.fires.remove(id); // hiss
            continue;
        }
        // The ground round a stuck flame reacts (#689): water puts it out, wood burns and
        // the fire creeps along it, ice and snow melt.
        if f.stuck && f.ticks_left % BURN_INTERVAL == 0 {
            let r = crate::elements::flame_reacts(world, f.pos);
            if r.quenched {
                world.fires.remove(id);
                continue;
            }
            if let Some(at) = r.catch {
                if catches > 0 && world.fires.len() < crate::elements::MAX_FLAMES {
                    catches -= 1;
                    world.fires.insert(Flame {
                        pos: at,
                        vel: Vec2Fx::ZERO,
                        stuck: false,
                        ticks_left: FLAME_TICKS,
                        damage: f.damage,
                        source: f.source,
                        spread: true,
                    });
                }
            }
        }
        if f.ticks_left % BURN_INTERVAL == 0 {
            let wids: Vec<tt_proto::WormId> = world.worms.iter().map(|(w, _)| w).collect();
            for wid in wids {
                if world.friendly_spared(wid, f.source) {
                    continue;
                }
                let hp = f.damage * world.damage_scale(f.source, wid);
                let Some(w) = world.worms.get_mut(wid) else {
                    continue;
                };
                if w.is_alive() && (w.pos - f.pos).length() - r_worm <= BURN_REACH {
                    crate::worm::damage(w, wid, hp, f.source, &mut world.events);
                }
            }
        }
        if let Some(slot) = world.fires.get_mut(id) {
            *slot = f;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{self, EffectCtx};
    use crate::turn::TeamSetup;
    use crate::Content;
    use tt_content::weapon::{BeamSpec, EffectSpec};
    use tt_proto::{Command, IVec2, PlayerId, SimEvent, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    fn world(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        World::with_terrain(31, c, t)
    }

    fn run(w: &mut World, c: &Content, n: u32) -> alloc::vec::Vec<SimEvent> {
        let mut out = alloc::vec::Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 2), c);
            out.extend(w.events.drain());
        }
        out
    }

    fn ctx(c: &Content, id: &str) -> EffectCtx {
        EffectCtx {
            weapon: c.weapons.id_of(id).expect(id),
            owner: None,
            dir: Vec2Fx::new(Fx::ONE, Fx::ZERO),
            immune: None,
        }
    }

    fn status(radius: i32, amount: i32, turns: u32) -> StatusSpec<Fx> {
        StatusSpec {
            radius_px: Fx::from_int(radius),
            amount: Fx::from_int(amount),
            turns,
        }
    }

    #[test]
    fn flames_scatter_burn_worms_hold_the_turn_and_burn_out() {
        let c = content();
        let run_once = || {
            let mut w = world(&c);
            let victim = w.spawn_worm(TeamId(0), IVec2::new(510, 299), Fx::from_int(100));
            run(&mut w, &c, 20);
            let src = ctx(&c, "flamethrower").source();
            ignite(&mut w, Vec2Fx::from_ints(500, 295), &status(60, 12, 0), src);
            assert_eq!(w.fires.iter().count(), 10);
            assert!(!w.is_quiet(), "fire holds the turn");
            run(&mut w, &c, 60);
            let hurt = w.worms.get(victim).expect("v").health;
            assert!(hurt < Fx::from_int(100), "burned: {hurt:?}");
            run(&mut w, &c, FLAME_TICKS + 40);
            assert!(w.fires.is_empty() && w.is_quiet(), "burned out");
            w.checksum()
        };
        assert_eq!(run_once(), run_once(), "deterministic");
    }

    #[test]
    fn flames_go_out_in_water() {
        let c = content();
        let mut w = world(&c);
        w.terrain.water_level = Fx::from_int(250);
        ignite(
            &mut w,
            Vec2Fx::from_ints(500, 200),
            &status(30, 10, 0),
            ctx(&c, "flamethrower").source(),
        );
        run(&mut w, &c, 120);
        assert!(w.fires.is_empty());
    }

    #[test]
    fn poison_ticks_each_turn_never_kills_and_heal_cures() {
        let c = content();
        let mut w = world(&c);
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
            &[IVec2::new(300, 299), IVec2::new(700, 299)],
            Fx::from_int(12),
        )
        .expect("setup");
        run(&mut w, &c, 5);
        let ids: alloc::vec::Vec<tt_proto::WormId> = w.worms.iter().map(|(id, _)| id).collect();
        let (a, b) = (ids[0], ids[1]);
        let at = w.worms.get(a).expect("a").pos;
        effects::apply(
            &mut w,
            &c,
            &ctx(&c, "acid_flask"),
            at,
            &EffectSpec::Poison(status(20, 5, 0)),
        );
        assert_eq!(w.worms.get(a).expect("a").poison, Fx::from_int(5));
        assert_eq!(w.worms.get(b).expect("b").poison, Fx::ZERO, "out of range");
        let skip = |w: &mut World| {
            let mut i = TickInput::empty(w.tick, 2);
            let me = w.active.map_or(0, |x| x.player.0 as usize);
            i.players[me].command = Some(Command::SkipTurn);
            w.step(&i, &c);
            run(w, &c, 200);
        };
        skip(&mut w);
        assert_eq!(w.worms.get(a).expect("a").health, Fx::from_int(7));
        skip(&mut w);
        skip(&mut w);
        assert_eq!(
            w.worms.get(a).expect("a").health,
            Fx::ONE,
            "poison stops at 1 HP"
        );
        assert!(w.worms.get(a).expect("a").is_alive());
        effects::apply(
            &mut w,
            &c,
            &EffectCtx {
                owner: Some(a),
                ..ctx(&c, "health_boost")
            },
            at,
            &EffectSpec::Heal(tt_content::weapon::HealSpec {
                amount: Fx::from_int(10),
                radius_px: Fx::ZERO,
                team: false,
            }),
        );
        assert_eq!(w.worms.get(a).expect("a").poison, Fx::ZERO, "cured");
    }

    #[test]
    fn frozen_worms_skip_their_turns() {
        let c = content();
        let mut w = world(&c);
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
            &[IVec2::new(300, 299), IVec2::new(700, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        run(&mut w, &c, 5);
        let me = w.active.expect("active");
        let other: tt_proto::WormId = w
            .worms
            .iter()
            .map(|(id, _)| id)
            .find(|&i| i != me.worm)
            .expect("o");
        let at = w.worms.get(other).expect("o").pos;
        effects::apply(
            &mut w,
            &c,
            &ctx(&c, "freeze_ray"),
            at,
            &EffectSpec::Freeze(status(10, 0, 2)),
        );
        let mut started = alloc::vec::Vec::new();
        for _ in 0..3 {
            let mut i = TickInput::empty(w.tick, 2);
            let p = w.active.map_or(0, |x| x.player.0 as usize);
            i.players[p].command = Some(Command::SkipTurn);
            w.step(&i, &c);
            for e in run(&mut w, &c, 200) {
                if let SimEvent::TurnStarted { worm, .. } = e {
                    started.push(worm);
                }
            }
        }
        // The frozen worm's next two turns are skipped, then it plays again.
        assert_eq!(started, [me.worm, me.worm, other]);
        assert_eq!(w.worms.get(other).expect("o").frozen_turns, 0, "thawed");
    }

    #[test]
    fn beams_hit_every_worm_in_line_up_to_terrain() {
        let c = content();
        let mut w = world(&c);
        let near = w.spawn_worm(TeamId(0), IVec2::new(300, 299), Fx::from_int(100));
        let far = w.spawn_worm(TeamId(0), IVec2::new(500, 299), Fx::from_int(100));
        // A wall between `far` and `behind`.
        for x in 600..610 {
            for y in 250..300 {
                w.terrain.set(x, y, m::ROCK);
            }
        }
        w.terrain.finish_tick();
        let behind = w.spawn_worm(TeamId(0), IVec2::new(700, 299), Fx::from_int(100));
        run(&mut w, &c, 20);
        let y = w.worms.get(near).expect("n").pos.y;
        effects::apply(
            &mut w,
            &c,
            &ctx(&c, "lightning_rod"),
            Vec2Fx::new(Fx::from_int(200), y),
            &EffectSpec::Beam(BeamSpec {
                range_px: Fx::from_int(900),
                damage_per_tick: Fx::ONE,
                duration_ticks: 30,
            }),
        );
        let hp = |w: &World, id| w.worms.get(id).expect("w").health;
        assert_eq!(hp(&w, near), Fx::from_int(70));
        assert_eq!(hp(&w, far), Fx::from_int(70));
        assert_eq!(hp(&w, behind), Fx::from_int(100), "the wall stops it");
    }
}
