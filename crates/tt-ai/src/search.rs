//! Candidate enumeration, the reduced-fidelity filter, the forward model and the pick.

use crate::shot::{power_for, Executor, Shot};
use tt_content::weapon::{AimMode, EffectSpec, ImpactBehaviour, LaunchKind, Tag};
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

/// Which weapons a plan may use: those of a vehicle kind (riding it), or those on foot.
#[derive(Clone, Copy, Debug)]
pub enum Arms<'c> {
    /// On foot: no `VehicleOnly` weapons, and no call-ins (those are planned apart).
    Foot,
    /// Riding this kind: only its listed weapons (§9.2).
    Riding(&'c tt_content::vehicle::ResolvedVehicle),
}

impl<'c> Arms<'c> {
    /// What the active worm holds right now.
    pub fn of(world: &World, content: &'c Content) -> Arms<'c> {
        world
            .active
            .and_then(|a| world.vehicle_of(a.worm))
            .and_then(|(_, v)| content.vehicles.get(v.kind.0 as usize))
            .map_or(Arms::Foot, Arms::Riding)
    }
}

/// Whether the team may use `weapon` now with `arms` (ammo left, not locked, not a
/// fragment).
fn usable_with(
    world: &World,
    content: &Content,
    team: TeamId,
    weapon: WeaponId,
    arms: Arms<'_>,
) -> bool {
    let Some(w) = content.weapons.get(weapon) else {
        return false;
    };
    if w.tags.contains(&Tag::Fragment) {
        return false;
    }
    let ok = match arms {
        Arms::Riding(k) => k.weapons.contains(&w.id),
        Arms::Foot => {
            !w.tags.contains(&Tag::VehicleOnly) && !matches!(w.launch, LaunchKind::VehicleEntry(_))
        }
    };
    if !ok {
        return false;
    }
    world
        .weapon_status(content, team, weapon)
        .is_some_and(|s| s.locked_rounds == 0 && s.ammo != Some(0))
}

/// The strongest explosion a weapon's effects make: (damage, radius px). A gas cloud
/// (#524) counts as its sting and poison over two turns across its reach; a gravity well as
/// its collapse blast, felt across half its reach (it drags moles in first).
fn blast(content: &Content, weapon: WeaponId) -> Option<(Fx, Fx)> {
    let w = content.weapons.get(weapon)?;
    w.effects
        .iter()
        .filter_map(|e| match e {
            EffectSpec::Explosion(x) => Some((x.damage, x.radius_px)),
            // A cloud stings evenly across its reach and poisons (#726: the forward model's
            // toll); doubled against the filter's linear falloff, so gas makes the
            // shortlist and the forward model judges it.
            EffectSpec::Cloud(c) => Some(((c.damage * 2 + c.poison * 3) * 2, c.radius_px * 3 / 4)),
            // A well drags moles into its collapse: its blast, doubled, over two thirds of
            // its pull.
            EffectSpec::Attract(a) => {
                let b = a.blast.as_deref().and_then(|b| content.weapons.id_of(b))?;
                let (d, r) = blast(content, b)?;
                Some((d * 2, r.max(a.radius_px * 2 / 3)))
            }
            _ => None,
        })
        .max_by_key(|(d, _)| *d)
}

/// Every shot the AI knows how to take with the weapons `team` may use: projectiles and
/// hitscan over facings × angles (× charges), and cursor strikes on each enemy.
pub fn candidates(world: &World, content: &Content, team: TeamId) -> Vec<Shot> {
    candidates_with(world, content, team, Arms::of(world, content))
}

/// [`candidates`] for a given set of [`Arms`] (e.g. what a vehicle would offer).
pub fn candidates_with(
    world: &World,
    content: &Content,
    team: TeamId,
    arms: Arms<'_>,
) -> Vec<Shot> {
    let enemies: Vec<Vec2Fx> = world
        .worms
        .iter()
        .filter(|(_, w)| w.is_alive() && w.team != team)
        .map(|(_, w)| w.pos)
        .collect();
    // The team's mole on turn, where shots start from.
    let shooter = world
        .active
        .and_then(|a| world.worms.get(a.worm))
        .filter(|w| w.team == team)
        .map(|w| w.pos);
    let mut out = Vec::new();
    for (id, w) in content.weapons.iter() {
        if !usable_with(world, content, team, id, arms) {
            continue;
        }
        let (lo, hi) = match w.aim {
            AimMode::Angular { min_deg, max_deg } => (min_deg, max_deg),
            // Level shots only: the angle is ignored, so one is enough.
            AimMode::FreeCursor | AimMode::DirectionOnly | AimMode::None => (Fx::ZERO, Fx::ZERO),
            // Homing (#688): lock on to each enemy and loft the shot its way; the forward
            // model plays the homing.
            AimMode::Trajectory => {
                if let LaunchKind::Projectile(_) = &w.launch {
                    let holds: Vec<u32> = match &w.charge {
                        Some(c) => [50i64, 80]
                            .iter()
                            .map(|p| ((c.charge_ticks as i64 * p + 99) / 100).max(1) as u32)
                            .collect(),
                        None => vec![1],
                    };
                    for e in &enemies {
                        let facing = match shooter {
                            Some(at) if e.x < at.x => -1,
                            _ => 1,
                        };
                        for &a in &[30i32, 60] {
                            for &hold in &holds {
                                out.push(Shot {
                                    weapon: id,
                                    facing,
                                    aim_cdeg: (a * 100) as i16,
                                    hold,
                                    target: Some(IVec2::new(
                                        e.x.floor_int() as i32,
                                        e.y.floor_int() as i32,
                                    )),
                                    fuse: None,
                                    bounce: None,
                                });
                            }
                        }
                    }
                }
                continue;
            }
        };
        // Hitscan (#688): besides the fixed angles, a ray straight at each enemy, which
        // the fixed angles rarely line up on at range.
        if let (LaunchKind::Hitscan(_), Some(at)) = (&w.launch, shooter) {
            for e in &enemies {
                let rel = *e - at;
                let facing = if rel.x < Fx::ZERO { -1 } else { 1 };
                let rad = Fx::atan2(-rel.y, rel.x.abs());
                let deg = (rad * 180 / Fx::PI).clamp(lo, hi);
                out.push(Shot {
                    weapon: id,
                    facing,
                    aim_cdeg: (deg * 100).floor_int() as i16,
                    hold: 1,
                    target: None,
                    fuse: None,
                    bounce: None,
                });
            }
        }
        match &w.launch {
            LaunchKind::Projectile(_) | LaunchKind::Hitscan(_) | LaunchKind::Dash(_) => {
                let holds: Vec<u32> = match &w.charge {
                    Some(c) => CHARGES
                        .iter()
                        .map(|p| ((c.charge_ticks as i64 * p + 99) / 100).max(1) as u32)
                        .collect(),
                    None => vec![0],
                };
                // Adjustable fuses: a few settings, so bouncers can be timed (§11.3 1–5).
                let fuses: Vec<Option<u8>> = match &w.fuse {
                    Some(f) if f.adjustable => vec![Some(1), Some(2), Some(3), Some(5)],
                    _ => vec![None],
                };
                for facing in [-1, 1] {
                    for &a in &ANGLES {
                        let a = Fx::from_int(a);
                        if a < lo || a > hi {
                            continue;
                        }
                        for &hold in &holds {
                            for &fuse in &fuses {
                                out.push(Shot {
                                    weapon: id,
                                    facing,
                                    aim_cdeg: (a * 100).floor_int() as i16,
                                    hold,
                                    target: None,
                                    fuse,
                                    bounce: None,
                                });
                            }
                        }
                    }
                }
            }
            // Devices (#692): set down facing either way; the forward model weighs them.
            LaunchKind::Utility
                if w.effects.iter().any(|e| {
                    matches!(e, EffectSpec::SpawnEntity(s) if tt_sim::devices::is_device(s.entity))
                }) =>
            {
                for facing in [-1, 1] {
                    out.push(Shot {
                        weapon: id,
                        facing,
                        aim_cdeg: 0,
                        hold: 0,
                        target: None,
                        fuse: None,
                        bounce: None,
                    });
                }
            }
            // Utility: only healing is understood (pass turn is the fallback anyway).
            LaunchKind::Utility if w.effects.iter().any(|e| matches!(e, EffectSpec::Heal(_))) => {
                out.push(Shot {
                    weapon: id,
                    facing: 1,
                    aim_cdeg: 0,
                    hold: 0,
                    target: None,
                    fuse: None,
                    bounce: None,
                });
            }
            LaunchKind::Melee(_) | LaunchKind::Placed(_) => {
                for facing in [-1, 1] {
                    out.push(Shot {
                        weapon: id,
                        facing,
                        aim_cdeg: 0,
                        hold: 0,
                        target: None,
                        fuse: None,
                        bounce: None,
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
                        fuse: None,
                        bounce: None,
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
    if let (Some(t), LaunchKind::Projectile(p)) = (shot.target, &w.launch) {
        // A homing shot (#688): it has to get out first. Flown without homing, a shot that
        // goes off near the shooter (walled in) is valued there; one that gets clear is
        // valued at the target, discounted, since homing can still miss.
        let aim = Fx::from_ratio(shot.aim_cdeg as i64, 100);
        let dir = tt_sim::firing::aim_dir(aim, shot.facing);
        let start = from + dir * (world.rules.movement.radius + Fx::from_int(4));
        let target = Vec2Fx::new(Fx::from_int(t.x), Fx::from_int(t.y));
        return match fly(world, w, p, start, dir, shot, wind_aware, 40, None) {
            Flight::Blast(at) if (at - from).length() < Fx::from_int(80) => {
                blast_value(world, team, at, damage, radius)
            }
            _ => blast_value(world, team, target, damage, radius) * 3 / 4,
        };
    }
    if let Some(t) = shot.target {
        let mut at = Vec2Fx::new(Fx::from_int(t.x), Fx::from_int(t.y));
        if matches!(w.launch, LaunchKind::AirStrike(_)) {
            // Strikes fall from the sky and go off on the first thing they hit: under a
            // roof that's the roof, not the target (#187).
            let top = IVec2::new(t.x, -16);
            if let Some(hit) = world.terrain.first_solid_along(top, t) {
                at = Vec2Fx::new(Fx::from_int(hit.before.x), Fx::from_int(hit.before.y));
            }
        }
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
            // Each ray deals the weapon's own blast (#688): a flat 15 a ray made a 20-round
            // burst of 2 HP look like 300 HP, and a 25 HP slug like 15.
            let per_ray = damage * Fx::from_int(h.rays.clamp(1, 64) as i32);
            match best {
                Some((_, false)) => per_ray,
                Some((_, true)) => -per_ray * 2,
                None => Fx::ZERO,
            }
        }
        // A walking bomb (#502): it marches along the ground the way it faces and goes off
        // on the first mole it reaches; the forward model checks the walk itself.
        LaunchKind::Projectile(p) if matches!(p.impact, ImpactBehaviour::Walk { .. }) => {
            let ImpactBehaviour::Walk { speed, .. } = p.impact else {
                return Fx::ZERO;
            };
            let ticks = w
                .fuse
                .as_ref()
                .map_or(600, |f| tt_sim::projectile::fuse_ticks(f.seconds));
            // Hops and turns waste some of the walk: count on two thirds of it.
            let reach = speed * Fx::from_int(ticks as i32) * 2 / 3;
            let first = world
                .worms
                .iter()
                .filter(|(id, o)| {
                    let rel = o.pos - from;
                    *id != me
                        && o.is_alive()
                        && rel.x * Fx::from_int(shot.facing) > Fx::ZERO
                        && rel.x.abs() <= reach
                        && rel.y.abs() <= Fx::from_int(60)
                })
                .min_by_key(|(_, o)| (o.pos.x - from.x).abs());
            match first {
                Some((_, o)) => blast_value(world, team, o.pos, damage, radius),
                None => Fx::ZERO,
            }
        }
        LaunchKind::Projectile(p) => {
            match fly(
                world,
                w,
                p,
                start,
                dir,
                shot,
                wind_aware,
                FLIGHT_TICKS,
                None,
            ) {
                Flight::Blast(at) => blast_value(world, team, at, damage, radius),
                Flight::Lost => Fx::ZERO,
            }
        }
        LaunchKind::Dash(d) => {
            // The worm flies along its aim and blows up on the first worm or wall (or at
            // the end of its range); it dies doing it.
            let end = start + dir * d.range_px;
            let wall = terrain
                .first_solid_along_fx(start, end)
                .map(|hit| Vec2Fx::from_ints(hit.pixel.x, hit.pixel.y));
            let mut at = wall.unwrap_or(end);
            let mut nearest = (at - start).length();
            let r = world.rules.movement.radius * 2;
            for (id, o) in world.worms.iter() {
                let rel = o.pos - start;
                let along = rel.dot(dir);
                if id == me || !o.is_alive() || along <= Fx::ZERO || along >= nearest {
                    continue;
                }
                if (rel - dir * along).length() <= r {
                    nearest = along;
                    at = o.pos;
                }
            }
            blast_value(world, team, at, damage, radius) - worm.health - Fx::from_int(60)
        }
        LaunchKind::Utility
            if w.effects.iter().any(
                |e| matches!(e, EffectSpec::SpawnEntity(s) if tt_sim::devices::is_device(s.entity)),
            ) =>
        {
            // A device (#692): what it would be worth set down here, facing this way.
            let kind = w
                .effects
                .iter()
                .find_map(|e| match e {
                    EffectSpec::SpawnEntity(s) => Some(s.entity),
                    _ => None,
                })
                .unwrap_or(tt_content::weapon::EntityKind::Decoy);
            device_value(world, kind, from, shot.facing as i8, Some(worm.team))
        }
        LaunchKind::Utility => {
            // Healing: what it would restore, worth more the more hurt the worm is.
            let heal = w
                .effects
                .iter()
                .find_map(|e| match e {
                    EffectSpec::Heal(h) => Some(h.amount),
                    _ => None,
                })
                .unwrap_or(Fx::ZERO);
            let missing = (Fx::from_int(100) - worm.health).max(Fx::ZERO);
            if worm.health < Fx::from_int(50) {
                heal.min(missing)
            } else {
                Fx::ZERO
            }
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
        // A charge at the feet: the blast there. A fused charge leaves time to retreat
        // (#720: the live AI and the forward model both do), so the placer itself doesn't
        // count against it; its teammates still do.
        LaunchKind::Placed(_) => {
            let fused = w
                .fuse
                .as_ref()
                .is_some_and(|f| f.seconds >= Fx::from_int(2));
            let v = blast_value(world, team, from, damage, radius);
            match world.worms.get(me) {
                Some(m) if fused => {
                    let d = (m.pos - from).length();
                    if d < radius {
                        v + damage * (Fx::ONE - d / radius) * 2
                    } else {
                        v
                    }
                }
                _ => v,
            }
        }
        _ => Fx::ZERO,
    }
}

/// How a [`fly`] ended.
enum Flight {
    /// It went off (fuse, terrain or a worm) here.
    Blast(Vec2Fx),
    /// Left the map, hit the water, or was still flying after the tick budget.
    Lost,
}

/// Integrate a projectile `w`/`p` from `start` along `dir` in fixed point: gravity, wind
/// (if `wind_aware`) and drag, against terrain, water and worms. The reduced-fidelity model
/// the filter scores with, and the trajectory hint draws (#257). Pushes every position to
/// `path` if given.
#[allow(clippy::too_many_arguments)]
fn fly(
    world: &World,
    w: &tt_content::weapon::Weapon<Fx>,
    p: &tt_content::weapon::ProjectileSpec<Fx>,
    start: Vec2Fx,
    dir: Vec2Fx,
    shot: &Shot,
    wind_aware: bool,
    max_ticks: u32,
    mut path: Option<&mut Vec<Vec2Fx>>,
) -> Flight {
    let terrain = &world.terrain;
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
        (world.wind.accel(&world.rules.wind) + world.env_wind_bias() * world.rules.wind.max_accel)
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
    // A fused body goes off when its fuse runs out, or (approximately) where it first
    // lands, whichever is first.
    let fuse_ticks = shot
        .fuse
        .map(|s| s as u32 * tt_sim::TICKS_PER_SECOND)
        .or_else(|| {
            w.fuse
                .as_ref()
                .map(|f| (f.seconds * Fx::from_int(60)).ceil_int().max(1) as u32)
        });
    for tick in 0..max_ticks {
        if fuse_ticks.is_some_and(|f| tick >= f) {
            return Flight::Blast(pos);
        }
        vel += Vec2Fx::new(wind, g);
        vel = vel - vel * p.drag;
        pos += vel;
        if let Some(path) = path.as_deref_mut() {
            path.push(pos);
        }
        if pos.x < Fx::ZERO || pos.x >= wpx || pos.y >= hpx.min(water) {
            return Flight::Lost;
        }
        // Leave the muzzle before testing worms (the shooter is immune briefly).
        let near_worm = tick > 4
            && world
                .worms
                .iter()
                .any(|(_, o)| o.is_alive() && (o.pos - pos).length() <= r);
        if near_worm || terrain.is_solid(pos.x.floor_int() as i32, pos.y.floor_int() as i32) {
            return Flight::Blast(pos);
        }
    }
    Flight::Lost
}

/// The first `ticks` of `shot`'s flight from the worm `me`, without wind: the trajectory
/// hint (#257). Empty unless the weapon is a projectile.
pub fn arc(world: &World, content: &Content, me: WormId, shot: &Shot, ticks: u32) -> Vec<Vec2Fx> {
    let (Some(worm), Some(w)) = (world.worms.get(me), content.weapons.get(shot.weapon)) else {
        return Vec::new();
    };
    let LaunchKind::Projectile(p) = &w.launch else {
        return Vec::new();
    };
    let aim = Fx::from_ratio(shot.aim_cdeg as i64, 100);
    let dir = tt_sim::firing::aim_dir(aim, shot.facing);
    let start = worm.pos + dir * (world.rules.movement.radius + Fx::from_int(4));
    let mut path = Vec::new();
    fly(world, w, p, start, dir, shot, false, ticks, Some(&mut path));
    path
}

/// What spending a round of `weapon` costs, in HP of damage (#688): nothing for infinite
/// weapons; for limited ones 6 plus 12 shared over the rounds left (18 for the last round,
/// 10 with three). Players save scarce weapons for the shot that needs them; without this
/// the AI fired its strongest weapon every turn and never touched the free ones.
pub fn ammo_cost(world: &World, content: &Content, team: TeamId, weapon: WeaponId) -> Fx {
    let Some(w) = content.weapons.get(weapon) else {
        return Fx::ZERO;
    };
    // Movement tools and vehicles are valued elsewhere.
    if matches!(
        w.launch,
        LaunchKind::Movement(_) | LaunchKind::VehicleEntry(_)
    ) {
        return Fx::ZERO;
    }
    // A leader's special (#715) is meant to be played: the leader may fall with it unused,
    // so it isn't hoarded like crate ammo (#720).
    if w.tags.contains(&Tag::Leader) {
        return Fx::from_int(4);
    }
    match world
        .weapon_status(content, team, weapon)
        .and_then(|s| s.ammo)
    {
        Some(n) => Fx::from_int(6) + Fx::from_int(12) / Fx::from_int(n.max(1) as i32),
        None => Fx::ZERO,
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
/// per kill, minus 1.5× friendly HP lost and 60 per friendly death; a leader's death is
/// worth 25 more, and the AI's own leader's HP counts double), the ticks used, and
/// whether the shot was fired at all (a worm that can't act never fires).
pub fn simulate(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    shot: &Shot,
) -> (Fx, u64, bool) {
    let mut sim = world.clone();
    let Some(team) = sim.worms.get(me).map(|w| w.team) else {
        return (Fx::ZERO, 0, false);
    };
    let before = health(&sim);
    let mut exec = Executor::new(shot.steps());
    let turn = sim.turn.turn_number;
    let mut fired = false;
    let mut ticks = 0;
    while ticks < SIM_TICKS {
        let mut input = TickInput::empty(sim.tick, players);
        if let Some(slot) = input.players.get_mut(player.0 as usize) {
            if !exec.is_done() {
                *slot = exec.next(&sim, me);
            } else if matches!(sim.turn.phase, TurnPhase::Retreat { .. }) {
                // The same retreat the live AI does.
                *slot = retreat_input(&sim, me);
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
        // Settled: out of the shot's phases, and any charge it left behind has gone off.
        // A gravity well (#726) pulls on into the retreat: wait for its collapse.
        let settled = fired
            && sim.projectiles.iter().all(|(_, p)| p.weather)
            && sim.hazards.wells.is_empty()
            && !matches!(
                phase,
                TurnPhase::Charge | TurnPhase::Fire | TurnPhase::Flight | TurnPhase::Settle { .. }
            );
        if settled || sim.turn.turn_number != turn || matches!(phase, TurnPhase::MatchOver { .. }) {
            break;
        }
        // A plan that ran out without firing (e.g. the weapon was refused) is worthless.
        if exec.is_done() && !fired && ticks > 30 {
            return (Fx::from_int(-1), ticks, false);
        }
    }
    let mut after = health(&sim);
    // The Reckoning comes after the retreat (#567): doomed moles go off then, so count what
    // their blasts will do to the moles round them, as if the shot had done it.
    for (id, hurt) in reckoning_toll(&sim, content) {
        if let Some(a) = after.iter_mut().find(|a| a.0 == id) {
            a.2 = (a.2 - hurt).max(Fx::ZERO);
        }
    }
    // Gas (#726): what clouds will still do after the shot settles. Each mole inside a
    // cloud the shot laid takes its sting at this turn's end and likely the next, and
    // poison it caught drains it at every Deploy until it's healed (three are counted).
    for (id, hurt) in cloud_toll(world, &sim) {
        if let Some(a) = after.iter_mut().find(|a| a.0 == id) {
            a.2 = (a.2 - hurt).max(Fx::ZERO);
        }
    }
    let mut score = Fx::ZERO;
    for ((id, t, h0), (_, _, h1)) in before.iter().zip(&after) {
        let lost = (*h0 - *h1).max(Fx::ZERO);
        let died = *h0 > Fx::ZERO && *h1 <= Fx::ZERO;
        // A leader (#715) carries its team's passive: worth hunting, worth guarding.
        let leader = world.is_leader(*id);
        if *t == team {
            let gained = (*h1 - *h0).max(Fx::ZERO);
            score += gained - lost - lost / 2 - if died { Fx::from_int(60) } else { Fx::ZERO };
            if leader {
                score -= lost / 2 + if died { Fx::from_int(30) } else { Fx::ZERO };
            }
        } else {
            score += lost + if died { Fx::from_int(30) } else { Fx::ZERO };
            if leader && died {
                score += Fx::from_int(25);
            }
        }
    }
    // Devices (#692): setting one down is worth what it will do; wrecking the enemy's is
    // worth the same to us.
    score += device_worth(&sim, team) - device_worth(world, team);
    (score, ticks, fired)
}

/// What the clouds laid between `before` and `after` will do to each mole (#726): a new
/// cloud's sting twice for every mole inside it, and three times the poison a mole caught
/// (it drains at each Deploy until healed, never below 1 HP).
pub fn cloud_toll(before: &World, after: &World) -> Vec<(WormId, Fx)> {
    let fresh: Vec<&tt_sim::hazards::Cloud> = after
        .hazards
        .clouds
        .iter()
        .filter(|c| !before.hazards.clouds.iter().any(|o| o.pos == c.pos))
        .collect();
    after
        .worms
        .iter()
        .filter(|(_, w)| w.is_alive())
        .filter_map(|(id, w)| {
            let was = before.worms.get(id).map_or(Fx::ZERO, |o| o.poison);
            let caught = (w.poison - was).max(Fx::ZERO);
            let sting: Fx = fresh
                .iter()
                .filter(|c| (w.pos - c.pos).length() <= c.radius())
                .map(|c| c.damage)
                .sum();
            let toll = (sting * 2 + caught * 3).min((w.health - Fx::ONE).max(Fx::ZERO));
            (toll > Fx::ZERO).then_some((id, toll))
        })
        .collect()
}

/// Does `weapon` set down a device (#692)?
pub fn places_device(content: &Content, weapon: WeaponId) -> bool {
    content.weapons.get(weapon).is_some_and(|w| {
        w.effects.iter().any(
            |e| matches!(e, EffectSpec::SpawnEntity(s) if tt_sim::devices::is_device(s.entity)),
        )
    })
}

/// What the devices on the map are worth to `team` (#692): its own count for it, the
/// enemy's against it. A sentry is worth 6, and 20 more with an enemy in its cone and
/// reach; a dome 4, and 12 more with one of `team`'s own moles under it and an enemy within
/// 300 px; a decoy 4; a launch pad 2; a beacon 6 while crates drop. A device is worth nothing as it wears out
/// past half its health.
pub fn device_worth(world: &World, team: TeamId) -> Fx {
    use tt_sim::devices as d;
    let mut worth = Fx::ZERO;
    for (_, o) in world.objects.iter() {
        if !d::is_device(o.kind) || o.health * 2 < d::health_of(o.kind) {
            continue;
        }
        let owner = d::owner_team(world, o);
        let v = device_value(world, o.kind, o.pos, o.facing, owner);
        worth += if owner == Some(team) { v } else { -v };
    }
    worth
}

/// What one device of `kind` at `pos` facing `facing`, owned by `owner`, is worth to its
/// owner (see [`device_worth`]).
pub fn device_value(
    world: &World,
    kind: tt_content::weapon::EntityKind,
    pos: Vec2Fx,
    facing: i8,
    owner: Option<TeamId>,
) -> Fx {
    use tt_content::weapon::EntityKind as K;
    use tt_sim::devices as d;
    let theirs = |t: TeamId| owner != Some(t);
    let v = match kind {
        K::Sentry => {
            let f = Fx::from_int(if facing < 0 { -1 } else { 1 });
            let covers = world.worms.iter().any(|(_, w)| {
                let dv = w.pos - pos;
                w.is_alive()
                    && theirs(w.team)
                    && dv.length() <= d::SENTRY_RANGE
                    && dv.x * f >= dv.length() * d::SENTRY_CONE_COS
                    // It needs a clear line of fire, from about its muzzle's height.
                    && world
                        .terrain
                        .first_solid_along(
                            tt_proto::IVec2::new(
                                pos.x.floor_int() as i32,
                                pos.y.floor_int() as i32 - 8,
                            ),
                            tt_proto::IVec2::new(
                                w.pos.x.floor_int() as i32,
                                w.pos.y.floor_int() as i32,
                            ),
                        )
                        .is_none()
            });
            6 + if covers { 20 } else { 0 }
        }
        K::Dome => {
            // Worth it over a mole of ours with an enemy close enough to shoot at it.
            let covers = world.worms.iter().any(|(_, w)| {
                w.is_alive() && !theirs(w.team) && (w.pos - pos).length() <= d::DOME_RADIUS
            });
            let threat = world.worms.iter().any(|(_, w)| {
                w.is_alive()
                    && theirs(w.team)
                    && (w.pos - pos).length() <= Fx::from_int(300)
                    // Not sealed away: open sky above it, so it could shoot at us.
                    && {
                        let (x, y) = (w.pos.x.floor_int() as i32, w.pos.y.floor_int() as i32);
                        (8..60).step_by(4).all(|dy| !world.terrain.solid_at(x, y - dy))
                    }
            });
            4 + if covers && threat { 12 } else { 0 }
        }
        K::Decoy => 4,
        K::LaunchPad => 2,
        K::Beacon if world.rules.crates.rate > Fx::ZERO => 6,
        _ => 0,
    };
    Fx::from_int(v)
}

/// What the Reckoning's death blasts will do (#567): for each doomed mole still in the
/// world, its `death_blast` explosion's falloff damage on every living mole in reach
/// (measured from the mole's edge, as the sim does), summed per mole. Chain reactions are
/// left out: an estimate for scoring, not a forecast.
pub fn reckoning_toll(world: &World, content: &Content) -> Vec<(WormId, Fx)> {
    let Some(blast) = world
        .rules
        .death_blast
        .and_then(|id| content.weapons.get(id))
        .and_then(|w| {
            w.effects.iter().find_map(|e| match e {
                EffectSpec::Explosion(x) => Some(x),
                _ => None,
            })
        })
    else {
        return Vec::new();
    };
    let doomed: Vec<Vec2Fx> = world
        .worms
        .iter()
        .filter(|(_, w)| w.doom.is_some() && w.is_present())
        .map(|(_, w)| w.pos)
        .collect();
    if doomed.is_empty() || blast.radius_px <= Fx::ZERO {
        return Vec::new();
    }
    let r = world.rules.movement.radius;
    let mut out = Vec::new();
    for (id, w) in world.worms.iter().filter(|(_, w)| w.is_alive()) {
        let mut hurt = Fx::ZERO;
        for at in &doomed {
            let d = (w.pos.distance(*at) - r).max(Fx::ZERO);
            if d < blast.radius_px {
                hurt += blast.damage * (Fx::ONE - d / blast.radius_px);
            }
        }
        if hurt > Fx::ZERO {
            out.push((id, hurt));
        }
    }
    out
}

/// The highest rise a walk hops (#713): well inside a forward jump's ~40 px, so the hop
/// clears it even when started a little early or late.
pub const HOP_RISE_PX: i32 = 22;

/// Whether walking the worm at `pos` straight to column `to_x` stays on its feet: following
/// the ground column by column, every rise is a climbable step or a wall `WalkTo` hops
/// (up to [`HOP_RISE_PX`], #713), every drop is short enough not to hurt, and nothing on
/// the way is in the sea (#188). Retreat doesn't hop; its walks are short.
pub fn safe_walk(world: &World, pos: Vec2Fx, to_x: i32) -> bool {
    let t = &world.terrain;
    let m = &world.rules.movement;
    let step = m.max_step_px as i32;
    let fall_ok = m.safe_drop_px().floor_int() as i32;
    let water = t.water_level.floor_int() as i32 - 2;
    let ground_at = |x: i32, y: i32, span: i32| {
        (y - span..=y + span).find(|&g| t.is_solid(x, g + 1) && !t.is_solid(x, g))
    };
    let (mut x, mut y) = (
        pos.x.floor_int() as i32,
        (pos.y + m.radius).floor_int() as i32 - 1,
    );
    let dir = (to_x - x).signum();
    while x != to_x {
        x += dir;
        let hop = || {
            // A wall: ground over it within a hop, with headroom to land.
            (y - HOP_RISE_PX..y - step)
                .rev()
                .find(|&g| t.is_solid(x, g + 1) && !t.is_solid(x, g))
                .filter(|&g| (g - 14..g).all(|h| !t.is_solid(x, h)))
        };
        match ground_at(x, y, step).or_else(|| t.is_solid(x, y).then(hop).flatten()) {
            Some(g) => y = g,
            None => {
                // A drop: where does it land?
                let Some(g) = (y..y + 400).find(|&g| t.is_solid(x, g + 1) && !t.is_solid(x, g))
                else {
                    return false; // off the map or into the void
                };
                if g - y > fall_ok {
                    return false; // a fall that hurts
                }
                y = g;
            }
        }
        if y >= water {
            return false;
        }
    }
    true
}

/// Retreat (§4.3): walk away from the nearest live charge within 160 px; otherwise stay.
pub fn retreat_input(world: &World, me: WormId) -> tt_proto::PlayerInput {
    let mut out = tt_proto::PlayerInput::EMPTY;
    let Some(worm) = world.worms.get(me) else {
        return out;
    };
    let near = world
        .projectiles
        .iter()
        .map(|(_, p)| p.pos)
        .filter(|p| (*p - worm.pos).length() < Fx::from_int(160))
        .min_by_key(|p| (*p - worm.pos).length());
    if let Some(p) = near {
        let away = if p.x <= worm.pos.x { 1 } else { -1 };
        // Not off a ledge or into the sea: a few steps ahead must be safe ground (#188).
        let ahead = worm.pos.x.floor_int() as i32 + away * 12;
        if safe_walk(world, worm.pos, ahead) {
            out.buttons = if away > 0 {
                tt_proto::Buttons::RIGHT
            } else {
                tt_proto::Buttons::LEFT
            };
        }
    }
    out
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
