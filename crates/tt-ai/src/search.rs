//! Candidate enumeration, the reduced-fidelity filter, the forward model and the pick.

use crate::shot::{power_for, Executor, Shot};
use tt_content::weapon::{AimMode, EffectSpec, LaunchKind, Tag};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, PlayerId, TeamId, TickInput, WeaponId, WormId};
use tt_rng::Pcg64;
use tt_sim::turn::TurnPhase;
use tt_sim::World;

/// Aim angles tried, in degrees (+ is up).
const ANGLES: [i32; 13] = [-30, -15, -5, 5, 15, 25, 35, 45, 55, 65, 75, 82, 88];
/// Charge shares tried, in percent of the full charge.
const CHARGES: [i64; 6] = [30, 45, 60, 72, 85, 100];
/// Longest filter flight, ticks.
const FLIGHT_TICKS: u32 = 600;
/// Longest forward simulation of one shot, ticks.
const SIM_TICKS: u64 = 1_200;

/// A candidate with its score (HP-like: enemy damage minus weighted friendly damage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scored {
    /// The shot.
    pub shot: Shot,
    /// Its score.
    pub score: Fx,
}

/// Whether the team may use `weapon` now (ammo left, not locked, not a fragment).
fn usable(world: &World, content: &Content, team: TeamId, weapon: WeaponId) -> bool {
    let Some(w) = content.weapons.get(weapon) else {
        return false;
    };
    if w.tags.contains(&Tag::Fragment) {
        return false;
    }
    world
        .weapon_status(content, team, weapon)
        .is_some_and(|s| s.locked_rounds == 0 && s.ammo != Some(0))
}

/// The strongest explosion a weapon's effects make: (damage, radius px).
fn blast(content: &Content, weapon: WeaponId) -> Option<(Fx, Fx)> {
    let w = content.weapons.get(weapon)?;
    w.effects
        .iter()
        .filter_map(|e| match e {
            EffectSpec::Explosion(x) => Some((x.damage, x.radius_px)),
            _ => None,
        })
        .max_by_key(|(d, _)| *d)
}

/// Every shot the AI knows how to take with the weapons `team` may use: projectiles and
/// hitscan over facings × angles (× charges), and cursor strikes on each enemy.
pub fn candidates(world: &World, content: &Content, team: TeamId) -> Vec<Shot> {
    let enemies: Vec<Vec2Fx> = world
        .worms
        .iter()
        .filter(|(_, w)| w.is_alive() && w.team != team)
        .map(|(_, w)| w.pos)
        .collect();
    let mut out = Vec::new();
    for (id, w) in content.weapons.iter() {
        if !usable(world, content, team, id) {
            continue;
        }
        let (lo, hi) = match w.aim {
            AimMode::Angular { min_deg, max_deg } => (min_deg, max_deg),
            // Level shots only: the angle is ignored, so one is enough.
            AimMode::FreeCursor | AimMode::DirectionOnly | AimMode::None => (Fx::ZERO, Fx::ZERO),
            _ => continue,
        };
        match &w.launch {
            LaunchKind::Projectile(_) | LaunchKind::Hitscan(_) => {
                let holds: Vec<u32> = match &w.charge {
                    Some(c) => CHARGES
                        .iter()
                        .map(|p| ((c.charge_ticks as i64 * p + 99) / 100).max(1) as u32)
                        .collect(),
                    None => vec![0],
                };
                for facing in [-1, 1] {
                    for &a in &ANGLES {
                        let a = Fx::from_int(a);
                        if a < lo || a > hi {
                            continue;
                        }
                        for &hold in &holds {
                            out.push(Shot {
                                weapon: id,
                                facing,
                                aim_cdeg: (a * 100).floor_int() as i16,
                                hold,
                                target: None,
                            });
                        }
                    }
                }
            }
            LaunchKind::Melee(_) | LaunchKind::Placed(_) => {
                for facing in [-1, 1] {
                    out.push(Shot {
                        weapon: id,
                        facing,
                        aim_cdeg: 0,
                        hold: 0,
                        target: None,
                    });
                }
            }
            LaunchKind::AirStrike(_) if matches!(w.aim, AimMode::FreeCursor) => {
                for e in &enemies {
                    out.push(Shot {
                        weapon: id,
                        facing: 1,
                        aim_cdeg: 0,
                        hold: 0,
                        target: Some(IVec2::new(e.x.floor_int() as i32, e.y.floor_int() as i32)),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Damage-like value of a blast at `at` for `team`: enemies within the radius count
/// positively, friends (and the shooter) negatively at double weight.
fn blast_value(world: &World, team: TeamId, at: Vec2Fx, damage: Fx, radius: Fx) -> Fx {
    let mut v = Fx::ZERO;
    for (_, w) in world.worms.iter().filter(|(_, w)| w.is_alive()) {
        let d = (w.pos - at).length();
        if d >= radius {
            continue;
        }
        let hit = damage * (Fx::ONE - d / radius);
        if w.team == team {
            v -= hit * 2;
        } else {
            v += hit;
        }
    }
    v
}

/// Reduced-fidelity score of `shot` by the worm `me` (projectile + terrain only): the
/// projectile is integrated in fixed point with gravity, wind (when `wind_aware`) and drag
/// until it hits terrain, a worm, water or leaves the map; the blast is valued there.
/// Hitscan rays are cast instead. Cursor strikes are valued at their target.
pub fn estimate(world: &World, content: &Content, me: WormId, shot: &Shot, wind_aware: bool) -> Fx {
    match world.worms.get(me) {
        Some(w) => estimate_from(world, content, me, w.pos, shot, wind_aware),
        None => Fx::ZERO,
    }
}

/// [`estimate`] as if the worm `me` stood at `from` (its centre): how good a spot is.
pub fn estimate_from(
    world: &World,
    content: &Content,
    me: WormId,
    from: Vec2Fx,
    shot: &Shot,
    wind_aware: bool,
) -> Fx {
    let Some(worm) = world.worms.get(me) else {
        return Fx::ZERO;
    };
    let Some(w) = content.weapons.get(shot.weapon) else {
        return Fx::ZERO;
    };
    let team = worm.team;
    let (damage, radius) =
        blast(content, shot.weapon).unwrap_or((Fx::from_int(20), Fx::from_int(12)));
    if let Some(t) = shot.target {
        let at = Vec2Fx::new(Fx::from_int(t.x), Fx::from_int(t.y));
        return blast_value(world, team, at, damage, radius);
    }
    let aim = Fx::from_ratio(shot.aim_cdeg as i64, 100);
    let dir = tt_sim::firing::aim_dir(aim, shot.facing);
    let start = from + dir * (world.rules.movement.radius + Fx::from_int(4));
    let terrain = &world.terrain;
    match &w.launch {
        LaunchKind::Hitscan(h) => {
            // First enemy or friend along the ray before terrain.
            let end = start + dir * h.range_px;
            let wall = terrain
                .first_solid_along_fx(start, end)
                .map(|hit| (Vec2Fx::from_ints(hit.pixel.x, hit.pixel.y) - start).length())
                .unwrap_or(h.range_px);
            let r = world.rules.movement.radius;
            let mut best: Option<(Fx, bool)> = None;
            for (id, o) in world.worms.iter() {
                if id == me || !o.is_alive() {
                    continue;
                }
                let rel = o.pos - start;
                let along = rel.dot(dir);
                if along <= Fx::ZERO || along > wall {
                    continue;
                }
                let off = (rel - dir * along).length();
                if off <= r && best.is_none_or(|(b, _)| along < b) {
                    best = Some((along, o.team == team));
                }
            }
            let per_ray = Fx::from_int(15) * Fx::from_int(h.rays.clamp(1, 64) as i32);
            match best {
                Some((_, false)) => per_ray,
                Some((_, true)) => -per_ray * 2,
                None => Fx::ZERO,
            }
        }
        LaunchKind::Projectile(p) => {
            let power = match &w.charge {
                Some(c) => power_for(c.min_power, c.max_power, shot.hold, c.charge_ticks),
                None => Fx::ONE,
            };
            let speed = p
                .launch_speed
                .unwrap_or(tt_sim::firing::STANDARD_LAUNCH_SPEED);
            let mut vel = dir * (speed * power);
            let mut pos = start;
            let g = world.rules.movement.gravity * p.gravity_scale * world.env_gravity();
            let wind = if wind_aware {
                (world.wind.accel(&world.rules.wind)
                    + world.env_wind_bias() * world.rules.wind.max_accel)
                    * p.wind_factor
            } else {
                Fx::ZERO
            };
            let water = terrain.water_level;
            let (wpx, hpx) = (
                Fx::from_int(terrain.width() as i32),
                Fx::from_int(terrain.height() as i32),
            );
            let r = world.rules.movement.radius + Fx::from_int(2);
            for tick in 0..FLIGHT_TICKS {
                vel += Vec2Fx::new(wind, g);
                vel = vel - vel * p.drag;
                pos += vel;
                if pos.x < Fx::ZERO || pos.x >= wpx || pos.y >= hpx.min(water) {
                    return Fx::ZERO;
                }
                // Leave the muzzle before testing worms (the shooter is immune briefly).
                let near_worm = tick > 4
                    && world
                        .worms
                        .iter()
                        .any(|(_, o)| o.is_alive() && (o.pos - pos).length() <= r);
                if near_worm || terrain.is_solid(pos.x.floor_int() as i32, pos.y.floor_int() as i32)
                {
                    return blast_value(world, team, pos, damage, radius);
                }
            }
            Fx::ZERO
        }
        LaunchKind::Melee(m) => {
            // The first worm within reach in front, roughly level with the shooter.
            let r = world.rules.movement.radius * 3;
            let hit = world.worms.iter().find(|(id, o)| {
                let rel = o.pos - from;
                *id != me
                    && o.is_alive()
                    && rel.x * Fx::from_int(shot.facing) > Fx::ZERO
                    && rel.x.abs() <= m.reach_px + r
                    && rel.y.abs() <= r
            });
            match hit {
                Some((_, o)) if o.team == team => -damage * 2,
                Some(_) => damage.max(Fx::from_int(20)),
                None => Fx::ZERO,
            }
        }
        // A charge at the feet: the blast there (the placer cannot leave before it goes off,
        // so its own damage counts).
        LaunchKind::Placed(_) => blast_value(world, team, from, damage, radius),
        _ => Fx::ZERO,
    }
}

/// Health of each living worm, for scoring.
fn health(world: &World) -> Vec<(WormId, TeamId, Fx)> {
    world
        .worms
        .iter()
        .map(|(id, w)| (id, w.team, if w.is_alive() { w.health } else { Fx::ZERO }))
        .collect()
}

/// Forward model: play `shot` for `player`'s worm `me` on a clone of `world` with the real
/// sim, until the shot settles (or [`SIM_TICKS`]). Returns the score (enemy HP lost + 30
/// per kill, minus 1.5× friendly HP lost and 60 per friendly death) and the ticks used.
pub fn simulate(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    shot: &Shot,
) -> (Fx, u64) {
    let mut sim = world.clone();
    let Some(team) = sim.worms.get(me).map(|w| w.team) else {
        return (Fx::ZERO, 0);
    };
    let before = health(&sim);
    let mut exec = Executor::new(shot.steps());
    let turn = sim.turn.turn_number;
    let mut fired = false;
    let mut ticks = 0;
    while ticks < SIM_TICKS {
        let mut input = TickInput::empty(sim.tick, players);
        if !exec.is_done() {
            if let Some(slot) = input.players.get_mut(player.0 as usize) {
                *slot = exec.next(&sim, me);
            }
        }
        sim.step(&input, content);
        sim.events.drain().for_each(drop);
        ticks += 1;
        let phase = &sim.turn.phase;
        if matches!(
            phase,
            TurnPhase::Fire | TurnPhase::Flight | TurnPhase::Settle { .. }
        ) {
            fired = true;
        }
        let settled = fired
            && !matches!(
                phase,
                TurnPhase::Charge | TurnPhase::Fire | TurnPhase::Flight | TurnPhase::Settle { .. }
            );
        if settled || sim.turn.turn_number != turn || matches!(phase, TurnPhase::MatchOver { .. }) {
            break;
        }
        // A plan that ran out without firing (e.g. the weapon was refused) is worthless.
        if exec.is_done() && !fired && ticks > 30 {
            return (Fx::from_int(-1), ticks);
        }
    }
    let after = health(&sim);
    let mut score = Fx::ZERO;
    for ((_, t, h0), (_, _, h1)) in before.iter().zip(&after) {
        let lost = (*h0 - *h1).max(Fx::ZERO);
        let died = *h0 > Fx::ZERO && *h1 <= Fx::ZERO;
        if *t == team {
            score -= lost + lost / 2 + if died { Fx::from_int(60) } else { Fx::ZERO };
        } else {
            score += lost + if died { Fx::from_int(30) } else { Fx::ZERO };
        }
    }
    (score, ticks)
}

/// `e^{-x}` for `x ≥ 0` in fixed point: `(1 − x/256)^256` by repeated squaring (relative
/// error under 1% where it matters); `0` beyond `x = 32`.
pub fn exp_neg(x: Fx) -> Fx {
    if x <= Fx::ZERO {
        return Fx::ONE;
    }
    if x >= Fx::from_int(32) {
        return Fx::ZERO;
    }
    let mut v = (Fx::ONE - x / 256).max(Fx::ZERO);
    for _ in 0..8 {
        v = v * v;
    }
    v
}

/// Softmax pick: shot `i` is chosen with weight `e^{(score_i − best)/temperature}`.
pub fn choose(scored: &[Scored], temperature: Fx, rng: &mut Pcg64) -> Option<Shot> {
    let best = scored.iter().map(|s| s.score).max()?;
    let t = temperature.max(Fx::from_ratio(1, 16));
    let weights: Vec<Fx> = scored
        .iter()
        .map(|s| exp_neg((best - s.score) / t))
        .collect();
    let total = weights.iter().fold(Fx::ZERO, |a, w| a + *w);
    let mut pick = rng.unit() * total;
    for (s, w) in scored.iter().zip(&weights) {
        if pick < *w {
            return Some(s.shot);
        }
        pick -= *w;
    }
    scored.iter().max_by_key(|s| s.score).map(|s| s.shot)
}
