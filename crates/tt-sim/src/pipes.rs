//! Warp pipes (#717): pairs of pipes stand on the map, and a mole that walks into one mouth
//! comes out of its twin; a projectile that flies into a mouth comes out of the other,
//! keeping its speed. They're placed at match setup (`map.pipes` pairs, on the `PIPES`
//! stream) on open surfaces at least a third of the map apart. Pipes aren't terrain: a
//! blast that takes the ground from under one leaves it hanging there, still working.

use crate::world::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, ProjectileId, SimEvent, WormId};

/// Ticks a mole spends inside a pipe (0.5 s).
pub const PIPE_TICKS: u8 = 30;
/// How close (px) a mole's centre or a projectile's path must come to a mouth to go in.
pub const MOUTH_REACH: i32 = 6;
/// Ticks after coming out before a mole or a projectile can go in again.
const COOLDOWN: u8 = 45;
/// How far out of the mouth (px) things come out.
const EXIT_PX: i32 = 9;

/// One end of a pipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mouth {
    /// Where the pipe stands: the ground under the mouth, px.
    pub at: IVec2,
    /// The way the opening faces, −1 (left) or 1 (right): things go in moving the other way.
    pub facing: i8,
}

impl Mouth {
    /// The mouth's centre, a mole's height above the ground.
    pub fn centre(&self) -> IVec2 {
        IVec2::new(self.at.x, self.at.y - 6)
    }

    /// Where something coming out of this mouth appears.
    fn exit(&self) -> Vec2Fx {
        let c = self.centre();
        Vec2Fx::new(
            Fx::from_int(c.x + EXIT_PX * i32::from(self.facing)),
            Fx::from_int(c.y),
        )
    }
}

/// A pair of linked mouths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pipe {
    /// The ends.
    pub ends: [Mouth; 2],
}

/// A mole on its way through a pipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Trip {
    /// The mole.
    pub worm: WormId,
    /// Which pipe, and the end it comes out of.
    pub pipe: u8,
    /// The end it comes out of.
    pub out: u8,
    /// Ticks until it does.
    pub ticks_left: u8,
}

/// The pipes and what's passing through them (state, in the checksum).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PipeState {
    /// The pairs, in placement order.
    pub pipes: Vec<Pipe>,
    /// Moles inside a pipe.
    pub trips: Vec<Trip>,
    /// Moles that just came out, and ticks before they may go in again.
    pub worm_cd: Vec<(WormId, u8)>,
    /// Projectiles that just came out, likewise.
    pub shot_cd: Vec<(ProjectileId, u8)>,
}

impl PipeState {
    /// Whether `worm` is inside a pipe.
    pub fn carrying(&self, worm: WormId) -> bool {
        self.trips.iter().any(|t| t.worm == worm)
    }
}

/// Place `pairs` pipe pairs on the world's open surfaces (setup, after the spawns): each
/// mouth on level ground open to the sky, with room to walk up to it from the side it
/// faces, away from `avoid` (the spawn points) and the other mouths; twins at least a third
/// of the map apart. Fewer pairs when the map has no room.
pub fn place(world: &mut World, pairs: u8, avoid: &[IVec2]) {
    if pairs == 0 {
        return;
    }
    let t = &world.terrain;
    let (w, h) = (t.width() as i32, t.height() as i32);
    let sea = t.water_level.floor_int() as i32;
    let solid = |x: i32, y: i32| t.solid_at(x, y);
    // The top surface of column x: the first solid pixel from the top.
    let top = |x: i32| (0..h).find(|&y| solid(x, y));
    // The surface at column x near height y (within 8 px), if there is one there.
    let surface_near =
        |x: i32, y: i32| (y - 8..=y + 8).find(|&yy| solid(x, yy) && !solid(x, yy - 1));
    // Level enough to stand a pipe on, with sky over it.
    let level = |x: i32, y: i32| {
        (-5..=5).all(|dx| surface_near(x + dx, y).is_some_and(|s| (s - y).abs() <= 3))
            && (-10..=10).all(|dx| (4..=30).all(|dy| !solid(x + dx, y - dy)))
    };
    // Room to walk up from side f: 28 px of ground a mole can walk (no step over 6 px per
    // 4 px), with headroom.
    let approach = |x: i32, y: i32, f: i32| {
        let mut prev = y;
        (4..=28).step_by(4).all(|k| {
            let cx = x + f * k;
            match surface_near(cx, prev) {
                Some(s) if (s - prev).abs() <= 6 && (3..=14).all(|dy| !solid(cx, s - dy)) => {
                    prev = s;
                    true
                }
                _ => false,
            }
        })
    };
    let mut spots: Vec<(IVec2, i8)> = Vec::new();
    let mut x = 48;
    while x < w - 48 {
        if let Some(y) = top(x) {
            if y > 40 && y < sea - 8 && level(x, y) {
                // Face the middle of the map if it can, else away from it.
                let toward = if x < w / 2 { 1 } else { -1 };
                let f = [toward, -toward].into_iter().find(|&f| approach(x, y, f));
                if let Some(f) = f {
                    spots.push((IVec2::new(x, y), f as i8));
                }
            }
        }
        x += 8;
    }
    let mut rng = world.rng.fork(crate::rng_domains::PIPES);
    let far = |a: IVec2, b: IVec2, d: i32| (a.x - b.x).abs() >= d || (a.y - b.y).abs() >= d;
    let mut placed: Vec<Pipe> = Vec::new();
    for _ in 0..pairs {
        let free: Vec<(IVec2, i8)> = spots
            .iter()
            .copied()
            .filter(|(p, _)| {
                avoid.iter().all(|a| far(*p, *a, 60))
                    && placed
                        .iter()
                        .flat_map(|q| q.ends)
                        .all(|m| far(*p, m.at, 120))
            })
            .collect();
        if free.len() < 2 {
            break;
        }
        let a = free[rng.below(free.len() as u64) as usize];
        let twins: Vec<(IVec2, i8)> = free
            .iter()
            .copied()
            .filter(|(p, _)| (p.x - a.0.x).abs() >= w / 3)
            .collect();
        if twins.is_empty() {
            continue;
        }
        let b = twins[rng.below(twins.len() as u64) as usize];
        placed.push(Pipe {
            ends: [
                Mouth {
                    at: a.0,
                    facing: a.1,
                },
                Mouth {
                    at: b.0,
                    facing: b.1,
                },
            ],
        });
    }
    world.pipes.pipes = placed;
}

/// Moles walking into a mouth go in; those inside come out when their time is up (after
/// the moles have moved: `before` is where each was at the start of the tick).
pub fn step_worms(world: &mut World, before: &[(WormId, Vec2Fx)]) {
    if world.pipes.pipes.is_empty() {
        return;
    }
    world.pipes.worm_cd.retain_mut(|(_, n)| {
        *n -= 1;
        *n > 0
    });
    // Out.
    let mut out = Vec::new();
    world.pipes.trips.retain_mut(|t| {
        t.ticks_left = t.ticks_left.saturating_sub(1);
        if t.ticks_left == 0 {
            out.push(*t);
            false
        } else {
            true
        }
    });
    for t in out {
        let Some(m) = world
            .pipes
            .pipes
            .get(t.pipe as usize)
            .map(|p| p.ends[t.out as usize])
        else {
            continue;
        };
        if let Some(worm) = world.worms.get_mut(t.worm) {
            worm.pos = m.exit();
            worm.motion.mode = crate::worm::MovementMode::Air;
            worm.vel = Vec2Fx::new(
                Fx::from_ratio(3, 2) * Fx::from_int(i32::from(m.facing)),
                Fx::from_int(-2),
            );
            worm.motion.facing = if m.facing < 0 {
                crate::worm::Facing::Left
            } else {
                crate::worm::Facing::Right
            };
            world.pipes.worm_cd.push((t.worm, COOLDOWN));
            world.events.push(SimEvent::PipeExit {
                worm: t.worm,
                at: m.centre(),
            });
        }
    }
    // In.
    let pipes = world.pipes.pipes.clone();
    for (id, was) in before {
        if world.pipes.carrying(*id) || world.pipes.worm_cd.iter().any(|(w, _)| w == id) {
            continue;
        }
        let Some(worm) = world.worms.get(*id) else {
            continue;
        };
        if worm.motion.mode != crate::worm::MovementMode::Walk || !worm.is_alive() {
            continue;
        }
        let dx = (worm.pos.x - was.x).signum().round_int();
        if dx == 0 {
            continue;
        }
        let c = IVec2::new(worm.pos.x.round_int() as i32, worm.pos.y.round_int() as i32);
        let hit = pipes.iter().enumerate().find_map(|(i, p)| {
            p.ends.iter().enumerate().find_map(|(e, m)| {
                let mc = m.centre();
                ((c.x - mc.x).abs() <= MOUTH_REACH
                    && (c.y - mc.y).abs() <= 8
                    && dx == -i64::from(m.facing))
                .then_some((i, e))
            })
        });
        if let Some((i, e)) = hit {
            let (from, to) = (pipes[i].ends[e], pipes[i].ends[1 - e]);
            if let Some(worm) = world.worms.get_mut(*id) {
                // Inside, it waits hidden at the far mouth.
                worm.pos = to.exit();
                worm.vel = Vec2Fx::ZERO;
            }
            world.pipes.trips.push(Trip {
                worm: *id,
                pipe: i as u8,
                out: (1 - e) as u8,
                ticks_left: PIPE_TICKS,
            });
            world.events.push(SimEvent::PipeEnter {
                worm: *id,
                from: from.centre(),
                to: to.centre(),
            });
        }
    }
}

/// Projectiles whose path this tick crossed a mouth, moving into it, come out of the twin
/// at the same speed, turned to leave it (`before`: where each was at the start).
pub fn step_projectiles(world: &mut World, before: &[(ProjectileId, Vec2Fx)]) {
    if world.pipes.pipes.is_empty() {
        return;
    }
    world.pipes.shot_cd.retain_mut(|(_, n)| {
        *n -= 1;
        *n > 0
    });
    let pipes = world.pipes.pipes.clone();
    let reach = Fx::from_int(MOUTH_REACH);
    for (id, a) in before {
        if world.pipes.shot_cd.iter().any(|(p, _)| p == id) {
            continue;
        }
        let Some(p) = world.projectiles.get(*id) else {
            continue;
        };
        if p.stuck || p.resting {
            continue;
        }
        let b = p.pos;
        let hit = pipes.iter().enumerate().find_map(|(i, pipe)| {
            pipe.ends.iter().enumerate().find_map(|(e, m)| {
                let mc = m.centre();
                let c = Vec2Fx::new(Fx::from_int(mc.x), Fx::from_int(mc.y));
                let into = (b.x - a.x).signum().round_int() == -i64::from(m.facing);
                (into && seg_dist(*a, b, c) <= reach).then_some((i, e))
            })
        });
        let Some((i, e)) = hit else {
            continue;
        };
        let (from, to) = (pipes[i].ends[e], pipes[i].ends[1 - e]);
        if let Some(p) = world.projectiles.get_mut(*id) {
            p.pos = to.exit();
            // In one way, out the other: across if the mouths face apart, back if alike.
            if from.facing == to.facing {
                p.vel.x = -p.vel.x;
            }
        }
        world.pipes.shot_cd.push((*id, COOLDOWN));
        world.events.push(SimEvent::PipeShot {
            from: from.centre(),
            to: to.centre(),
        });
    }
}

/// Distance from `c` to the segment `a`–`b`.
fn seg_dist(a: Vec2Fx, b: Vec2Fx, c: Vec2Fx) -> Fx {
    let ab = b - a;
    let len2 = ab.dot(ab);
    let t = if len2 > Fx::ZERO {
        ((c - a).dot(ab) / len2).clamp(Fx::ZERO, Fx::ONE)
    } else {
        Fx::ZERO
    };
    (a + ab * t - c).length()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnPhase};
    use tt_content::Content;
    use tt_proto::{Buttons, Command, PlayerId, PlayerInput, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    /// Flat ground at y 300, two moles, a pipe with mouths at x 300 (facing right) and
    /// x 800 (facing left), the turn handed to team 0's mole at x 340.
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
        w.rules.crates.rate = Fx::ZERO;
        w.rules.leaders.clear();
        w.rules.pipes = 0;
        w.rules.trees = 0;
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
            &[IVec2::new(340, 299), IVec2::new(600, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        // No loot caches or map objects in the way.
        w.objects = Default::default();
        w.crates = Default::default();
        w.pipes.pipes = alloc::vec![Pipe {
            ends: [
                Mouth {
                    at: IVec2::new(300, 300),
                    facing: 1,
                },
                Mouth {
                    at: IVec2::new(800, 300),
                    facing: -1,
                },
            ],
        }];
        (c, w)
    }

    /// One tick, `p` the active player's input (if any).
    fn step(c: &Content, w: &mut World, p: PlayerInput) -> Vec<SimEvent> {
        let mut input = TickInput::empty(w.tick, 2);
        let who = w.active.map_or(0, |a| a.player.0 as usize);
        input.players[who] = p;
        w.step(&input, c);
        w.events.drain().collect()
    }

    /// Into the first turn's Aim; the turn's mole stands at x 340, the other far right.
    fn to_aim(c: &Content, w: &mut World) -> WormId {
        for _ in 0..400 {
            if w.turn.phase == TurnPhase::Aim {
                break;
            }
            let cmd =
                matches!(w.turn.phase, TurnPhase::Ready { .. }).then(|| Command::SelectWeapon {
                    weapon: c.weapons.id_of("bazooka").expect("bazooka"),
                });
            step(
                c,
                w,
                PlayerInput {
                    command: cmd,
                    ..PlayerInput::EMPTY
                },
            );
        }
        let me = w.turn.worm.expect("worm");
        let ids: Vec<WormId> = w.worms.iter().map(|(id, _)| id).collect();
        for id in ids {
            let x = if id == me { 340 } else { 950 };
            if let Some(worm) = w.worms.get_mut(id) {
                worm.pos.x = Fx::from_int(x) + Fx::HALF;
            }
        }
        me
    }

    #[test]
    fn a_mole_walking_into_a_mouth_comes_out_of_its_twin() {
        let (c, mut w) = setup();
        let me = to_aim(&c, &mut w);
        let mut entered = false;
        let mut out = None;
        for _ in 0..240 {
            let ev = step(
                &c,
                &mut w,
                PlayerInput {
                    buttons: Buttons::LEFT,
                    ..PlayerInput::EMPTY
                },
            );
            entered |= ev
                .iter()
                .any(|e| matches!(e, SimEvent::PipeEnter { worm, .. } if *worm == me));
            if let Some(at) = ev.iter().find_map(|e| match e {
                SimEvent::PipeExit { worm, at } if *worm == me => Some(*at),
                _ => None,
            }) {
                out = Some(at);
                break;
            }
        }
        assert!(entered, "went in");
        assert_eq!(out, Some(IVec2::new(800, 294)), "came out of the twin");
        // It leaves moving away from the pipe (left), then lands.
        let x0 = w.worms.get(me).expect("me").pos.x;
        for _ in 0..60 {
            step(&c, &mut w, PlayerInput::EMPTY);
        }
        let worm = w.worms.get(me).expect("me");
        assert!(worm.pos.x < x0, "moved away from the mouth");
        assert_eq!(worm.motion.mode, crate::worm::MovementMode::Walk);
        assert_eq!(worm.health, Fx::from_int(100), "unhurt");
    }

    #[test]
    fn a_projectile_into_a_mouth_comes_out_of_the_twin_at_the_same_speed() {
        let (c, mut w) = setup();
        let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
        let speed = Fx::from_int(6);
        let id = w.spawn_projectile(
            &c,
            bazooka,
            Vec2Fx::new(Fx::from_int(330), Fx::from_int(294)),
            Vec2Fx::new(-speed, Fx::ZERO),
            None,
            None,
        );
        let mut through = false;
        for _ in 0..10 {
            let ev = step(&c, &mut w, PlayerInput::EMPTY);
            through |= ev.iter().any(|e| matches!(e, SimEvent::PipeShot { .. }));
            if through {
                break;
            }
        }
        assert!(through, "went through");
        let p = w.projectiles.get(id).expect("still flying");
        assert!(
            p.pos.x > Fx::from_int(780) && p.pos.x < Fx::from_int(800),
            "{:?}",
            p.pos
        );
        // The mouths face apart: it keeps going left, out of the far mouth.
        assert!(p.vel.x < Fx::ZERO);
        assert!((p.vel.length() - speed).abs() < Fx::ONE, "kept its speed");
    }

    #[test]
    fn pipes_are_placed_far_apart_on_a_generated_map() {
        let c = tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("scheme");
        let map = tt_proto::MapParams {
            map_type: tt_proto::MapTypeId("classic_hills".into()),
            theme: tt_proto::ThemeId("grassland".into()),
            size: tt_proto::MapSize::Medium,
            seed: 21,
            water_level: Fx::from_ratio(1, 10),
            cavern: false,
            object_density: Fx::ZERO,
            bridges: 0,
            custom: Default::default(),
        };
        let (mut w, spawns) =
            World::generate(21, &c, &map, &tt_mapgen::Requirements::for_match(2, 2)).expect("map");
        w.rules.pipes = 2;
        let teams = [
            TeamSetup {
                player: PlayerId(0),
                worms: 2,
            },
            TeamSetup {
                player: PlayerId(1),
                worms: 2,
            },
        ];
        w.setup_match(&teams, &spawns, Fx::from_int(100))
            .expect("setup");
        assert_eq!(w.pipes.pipes.len(), 2);
        let width = w.terrain.width() as i32;
        for p in &w.pipes.pipes {
            assert!((p.ends[0].at.x - p.ends[1].at.x).abs() >= width / 3);
            for m in p.ends {
                assert!(w.terrain.solid_at(m.at.x, m.at.y), "on the ground");
                assert!(!w.terrain.solid_at(m.at.x, m.at.y - 10), "open above");
            }
        }
    }
}
