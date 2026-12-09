//! The effect walker (CLAUDE.md §7.2): runs a weapon's [`EffectSpec`] list at a point.
//!
//! Every launch kind and impact ends here. A projectile detonating, a hitscan ray landing,
//! a melee blow and a utility weapon all call [`run`] with an [`EffectCtx`], and each
//! effect has one handler. Adding an effect means adding one variant in `tt-content` and one
//! arm in [`apply`]. See `docs/behaviour-nodes.md`.
//!
//! `SpawnWeather` starts an environmental event at once (supers). Burn
//! scatters [`crate::fires`]; Poison and Freeze set worm status (ticked by the turn machine).
//! Beam is applied instantly along the shot.
//! `Homing` acts during flight (in [`crate::projectile`]) and does nothing on landing.

use crate::projectile::{explode, falloff, KNOCKBACK_SPEED};
use crate::worm::{self, MovementMode};
use crate::World;
use alloc::vec::Vec;
use tt_content::weapon::{
    BeamSpec, ClusterSpec, EffectSpec, EntityKind, Falloff, HealSpec, PaintShape, PaintSpec,
    PushSpec, SpawnEntitySpec, StatusSpec,
};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, IVec2, MaterialId, SimEvent, WeaponId, WormId};
use tt_terrain::{DebrisConfig, PaintMode};

/// Where effects come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectCtx {
    /// The weapon whose effects run.
    pub weapon: WeaponId,
    /// The worm credited (and teleported/healed by self-targeted effects).
    pub owner: Option<WormId>,
    /// Unit direction of the shot (flight or aim); zero if none. Directional effects
    /// (Drill, directional Push, Bar paint) use it.
    pub dir: Vec2Fx,
    /// A worm the effects do not touch (the attacker in melee).
    pub immune: Option<WormId>,
}

impl EffectCtx {
    /// Damage source for this context.
    pub fn source(&self) -> DamageSource {
        DamageSource::Weapon {
            weapon: self.weapon,
            by: self.owner,
        }
    }
}

/// Bomblet speed for the `Cluster` impact (the effect form sets its own), px/tick.
pub const IMPACT_CLUSTER_SPEED: Fx = Fx::from_int(4);
/// Fan half-angle for the `Cluster` impact, degrees.
pub const IMPACT_CLUSTER_SPREAD: Fx = Fx::from_int(50);

/// Run every effect of `ctx.weapon` at `at`, in list order.
pub fn run(world: &mut World, content: &Content, ctx: &EffectCtx, at: Vec2Fx) {
    let Some(weapon) = content.weapons.get(ctx.weapon) else {
        return;
    };
    for effect in &weapon.effects {
        apply(world, content, ctx, at, effect);
    }
}

/// Run one effect.
pub fn apply(
    world: &mut World,
    content: &Content,
    ctx: &EffectCtx,
    at: Vec2Fx,
    effect: &EffectSpec<Fx>,
) {
    match effect {
        EffectSpec::Explosion(x) => explode(world, at, x, ctx.source(), ctx.immune),
        EffectSpec::Cluster(c) => cluster(world, content, ctx, at, c),
        EffectSpec::Push(p) => push(world, ctx, at, p),
        EffectSpec::Teleport => teleport(world, ctx, at),
        EffectSpec::Heal(h) => heal(world, ctx, at, h),
        EffectSpec::TerrainPaint(p) => paint(world, ctx, at, p),
        EffectSpec::Drill(d) => {
            let dir = if d.down || ctx.dir == Vec2Fx::ZERO {
                Vec2Fx::new(Fx::ZERO, Fx::ONE)
            } else {
                ctx.dir
            };
            // A mole using it digs over time (#669), moving with the face.
            let digger = ctx.owner.filter(|o| {
                world
                    .worms
                    .get(*o)
                    .is_some_and(|w| (w.pos - at).length() <= world.rules.movement.radius)
            });
            match (d.speed_px, digger) {
                (Some(speed), Some(worm)) if speed > Fx::ZERO => {
                    world.turn.dig = Some(crate::turn::Dig {
                        worm,
                        weapon: ctx.weapon,
                        dir,
                        left: d.length_px,
                        speed,
                        radius: d.radius_px,
                        damage: d.damage.unwrap_or(Fx::ZERO),
                        ticks: 0,
                    });
                }
                _ => carve_tunnel(world, at, at + dir * d.length_px, d.radius_px),
            }
        }
        // Acts during flight (see `projectile`).
        EffectSpec::Homing(_) => {}
        EffectSpec::SpawnEntity(s) => spawn_entities(world, content, ctx, at, s),
        EffectSpec::Burn(s) => crate::fires::ignite(world, at, s, ctx.source()),
        EffectSpec::Poison(s) => poison(world, ctx, at, s),
        EffectSpec::Freeze(s) => freeze(world, ctx, at, s),
        EffectSpec::Beam(b) => beam(world, ctx, at, b),
        EffectSpec::SpawnWeather(s) => {
            if let Some(id) = content.effect_id(&s.event) {
                crate::environment::start_now(world, id);
            }
        }
        EffectSpec::CrateSpy => world.turn.crate_spy = true,
        EffectSpec::Shield(s) => shield(world, ctx, s),
        EffectSpec::Revive(r) => revive(world, ctx, r.hp),
        EffectSpec::Rally(r) => rally(world, ctx, r.factor),
        EffectSpec::Cloud(c) => crate::hazards::lay_cloud(world, ctx, at, c),
        EffectSpec::Attract(a) => crate::hazards::open_well(world, content, ctx, at, a),
        EffectSpec::Buff(b) => buff(world, ctx, b.kind),
    }
}

/// A turn boost for the firing worm's team (#524).
fn buff(world: &mut World, ctx: &EffectCtx, kind: tt_content::weapon::BuffKind) {
    let Some(team) = ctx.owner.and_then(|o| world.worms.get(o)).map(|w| w.team) else {
        return;
    };
    let laser = kind == tt_content::weapon::BuffKind::LaserSight;
    if laser {
        world.turn.laser = true;
    } else {
        world.turn.quick = true;
    }
    world.events.push(SimEvent::Buffed { team, laser });
}

/// Whether `effect`, used by `worm` as an instant action, would change anything (#363).
/// Effects other than crate spy and shield always act.
pub fn would_act(world: &World, worm: WormId, effect: &EffectSpec<Fx>) -> bool {
    let Some(w) = world.worms.get(worm) else {
        return false;
    };
    match effect {
        EffectSpec::CrateSpy => !world.turn.crate_spy,
        EffectSpec::Shield(s) => team_worms(world, w.team)
            .any(|(_, m)| m.shield_turns < s.turns || m.shield_factor > s.factor),
        EffectSpec::Revive(_) => world.last_fallen(w.team).is_some(),
        EffectSpec::Rally(r) => world.turn.rally.is_none_or(|f| f < r.factor),
        EffectSpec::Buff(b) => match b.kind {
            tt_content::weapon::BuffKind::LaserSight => !world.turn.laser,
            tt_content::weapon::BuffKind::QuickWalk => !world.turn.quick,
        },
        _ => true,
    }
}

/// The living worms of `team`, in index order.
fn team_worms(
    world: &World,
    team: tt_proto::TeamId,
) -> impl Iterator<Item = (WormId, &crate::entities::Worm)> {
    world
        .worms
        .iter()
        .filter(move |(_, w)| w.team == team && w.is_alive())
}

/// Shield the owner's team (#363): every living worm takes `factor` × damage until the
/// team's next `turns` turns start. A stronger or longer shield replaces a weaker one.
fn shield(world: &mut World, ctx: &EffectCtx, s: &tt_content::weapon::ShieldSpec<Fx>) {
    let Some(team) = ctx.owner.and_then(|o| world.worms.get(o)).map(|w| w.team) else {
        return;
    };
    let ids: alloc::vec::Vec<WormId> = team_worms(world, team).map(|(id, _)| id).collect();
    for id in ids {
        let Some(w) = world.worms.get_mut(id) else {
            continue;
        };
        w.shield_turns = w.shield_turns.max(s.turns);
        w.shield_factor = w.shield_factor.min(s.factor);
        world.events.push(SimEvent::Shielded {
            worm: id,
            turns: w.shield_turns,
        });
    }
}

fn ipoint(v: Vec2Fx) -> IVec2 {
    IVec2::new(v.x.floor_int() as i32, v.y.floor_int() as i32)
}

/// Carve a capsule from `a` to `b` (tunnels), detach islands and report it.
pub fn carve_tunnel(world: &mut World, a: Vec2Fx, b: Vec2Fx, radius: Fx) {
    let r = radius.round_int().clamp(1, 256) as u32;
    let (ia, ib) = (ipoint(a), ipoint(b));
    let region = world.terrain.carve_capsule(ia, ib, r);
    world
        .terrain
        .detach_islands(region, &DebrisConfig::default());
    crate::liquid::wake_region(world, region);
    world.events.push(SimEvent::TerrainCarved {
        center: ib,
        radius: r as u16,
    });
}

/// Scatter `spec.count` bodies of `spec.spawn` in an even fan around straight up, all at
/// `spec.speed` (#500: no jitter, so a player can learn where bomblets land).
pub fn cluster(
    world: &mut World,
    content: &Content,
    ctx: &EffectCtx,
    at: Vec2Fx,
    spec: &ClusterSpec<Fx>,
) {
    let Some(spawn) = content.weapons.id_of(&spec.spawn) else {
        return;
    };
    let n = spec.count.max(1) as i64;
    // Start slightly above the blast so bomblets do not begin inside fresh rubble.
    let origin = at - Vec2Fx::new(Fx::ZERO, Fx::from_int(3));
    for i in 0..n {
        // Evenly fanned from -spread to +spread around +90° (up).
        let t = if n == 1 {
            Fx::ZERO
        } else {
            Fx::from_ratio(2 * i, n - 1) - Fx::ONE
        };
        let angle = Fx::from_int(90) + spec.spread_deg * t;
        let speed = spec.speed;
        let dir = crate::firing::aim_dir(angle, 1);
        let fuse_override = None;
        world.spawn_projectile(
            content,
            spawn,
            origin,
            dir * speed,
            ctx.owner,
            fuse_override,
        );
    }
}

/// Knockback speed per hit point a blast deals, px/tick (#487), up to [`KNOCKBACK_KNEE`]:
/// 45 HP throws a worm at 3.75 px/tick, so knockback follows damage across every weapon.
pub const KNOCKBACK_PER_HP: Fx = Fx::from_raw((1i64 << 32) / 12);
/// Damage past which the throw grows with its square root, not linearly, so the range
/// (which goes with speed squared) grows only in proportion to the damage.
pub const KNOCKBACK_KNEE: Fx = Fx::from_int(45);

/// How hard a hit throws: `KNOCKBACK_PER_HP` × the damage it deals there (square-rooted
/// past the knee) × the weapon's `knockback`, or for a pure push (no damage)
/// [`KNOCKBACK_SPEED`] × force × falloff.
pub fn kick_speed(damage_here: Fx, knockback: Fx, f: Fx) -> Fx {
    if damage_here > KNOCKBACK_KNEE {
        KNOCKBACK_PER_HP * KNOCKBACK_KNEE * (damage_here / KNOCKBACK_KNEE).sqrt() * knockback
    } else if damage_here > Fx::ZERO {
        KNOCKBACK_PER_HP * damage_here * knockback
    } else {
        KNOCKBACK_SPEED * knockback * f
    }
}

/// Which way a hit throws: along `push_dir` if given, else away from the blast; tilted up
/// (Worms' "explosion bias", so a hit underfoot or on the head lifts), and kept at least
/// 35° above level for anything standing, which always leaves the ground.
pub fn kick_dir(push_dir: Option<Vec2Fx>, offset: Vec2Fx, standing: bool) -> Vec2Fx {
    // An aimed push (a bat, #500) sends the worm along the aim, lifted just off the ground;
    // a blast throws it away from the centre, tilted up.
    let (mut dir, lift) = match push_dir {
        Some(d) => (d, Fx::from_ratio(17, 100)), // sin 10°
        None => {
            let mut d = offset.normalize_or_zero();
            d.y -= Fx::HALF;
            (d, Fx::from_ratio(57, 100)) // sin 35°
        }
    };
    dir = dir.normalize_or_zero();
    if dir == Vec2Fx::ZERO {
        return Vec2Fx::new(Fx::ZERO, -Fx::ONE);
    }
    if standing && dir.y > -lift {
        let side = (Fx::ONE - lift * lift).sqrt();
        dir = Vec2Fx::new(if dir.x < Fx::ZERO { -side } else { side }, -lift);
    }
    dir
}

/// Apply knockback (and `damage`, if any) to every living worm within `radius` of `at`,
/// measured from the worm's edge, in worm index order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn blast(
    world: &mut World,
    at: Vec2Fx,
    radius: Fx,
    curve: Falloff,
    damage: Fx,
    knockback: Fx,
    push_dir: Option<Vec2Fx>,
    source: DamageSource,
    immune: Option<WormId>,
) {
    let r_worm = world.rules.movement.radius;
    // `physics.knockbackScale` (#574): everything is thrown that much harder.
    let knockback = knockback * world.rules.movement.knockback_scale;
    let ids: Vec<WormId> = world.worms.iter().map(|(id, _)| id).collect();
    // Friendly fire off: teammates still get knocked about, but take no damage.
    let spared: Vec<WormId> = ids
        .iter()
        .copied()
        .filter(|&id| world.friendly_spared(id, source))
        .collect();
    // Shield domes (#692) take half of a blast from outside them off the moles inside.
    let domes = crate::devices::domes(world);
    for wid in ids {
        if Some(wid) == immune {
            continue;
        }
        let Some(w) = world.worms.get_mut(wid) else {
            continue;
        };
        // Doomed moles (#519) are still thrown about; `damage` passes them by.
        if !w.is_present() {
            continue;
        }
        let offset = w.pos - at;
        let d = (offset.length() - r_worm).max(Fx::ZERO);
        let f = falloff(curve, d, radius) * crate::devices::dome_scale(&domes, at, w.pos);
        if f.is_zero() {
            continue;
        }
        // Knockback (#487): as hard as the hit (so every weapon throws in proportion to the
        // damage it deals), along `push_dir` or away from the centre, biased upwards; a
        // worm on the ground always leaves it.
        let standing = w.motion.mode == MovementMode::Walk;
        let kick = kick_speed(damage * f, knockback, f);
        if kick > Fx::ZERO {
            worm::knock(w, kick_dir(push_dir, offset, standing) * kick);
        }
        if spared.contains(&wid) {
            continue;
        }
        let dmg = (damage * f).round();
        let scale = world.damage_scale(source, wid);
        let dmg = if scale == Fx::ONE {
            dmg
        } else {
            (dmg * scale).round()
        };
        let Some(w) = world.worms.get_mut(wid) else {
            continue;
        };
        worm::damage(w, wid, dmg, source, &mut world.events);
    }
    // Vehicles: explosive damage scaled by their kind, and a heavier shove (§9.2). A
    // destroyed one is wrecked on its next step.
    let vids: Vec<tt_proto::VehicleId> = world.vehicles.iter().map(|(id, _)| id).collect();
    for vid in vids {
        let Some(v) = world.vehicles.get_mut(vid) else {
            continue;
        };
        let offset = v.pos - at;
        let d = (offset.length() - v.radius).max(Fx::ZERO);
        let f = falloff(curve, d, radius);
        if f.is_zero() {
            continue;
        }
        v.health = (v.health - (damage * f).round() * v.damage_scale).max(Fx::ZERO);
        let kick = kick_speed(damage * f, knockback, f) / 2;
        if kick > Fx::ONE {
            v.vel += kick_dir(push_dir, offset, v.grounded) * kick;
            v.grounded = false;
        }
    }
    // Crates: knocked out of their parachutes and flung.
    let cids: Vec<tt_proto::CrateId> = world.crates.iter().map(|(id, _)| id).collect();
    for cid in cids {
        let Some(c) = world.crates.get_mut(cid) else {
            continue;
        };
        let offset = c.pos - at;
        let d = (offset.length() - crate::crates::RADIUS).max(Fx::ZERO);
        let f = falloff(curve, d, radius);
        let kick = kick_speed(damage * f, knockback, f);
        if kick > Fx::ZERO {
            c.vel += kick_dir(None, offset, true) * kick;
            c.resting = false;
            c.parachute = false;
        }
    }
    // Objects: flung like worms; barrels take the damage, mines are set off.
    let oids: Vec<tt_proto::ObjectId> = world.objects.iter().map(|(id, _)| id).collect();
    for oid in oids {
        let Some(o) = world.objects.get_mut(oid) else {
            continue;
        };
        let offset = o.pos - at;
        let d = (offset.length() - crate::objects::RADIUS).max(Fx::ZERO);
        let f = falloff(curve, d, radius);
        if f.is_zero() {
            continue;
        }
        // Devices (#692) are heavier: thrown half as far, and a dome stays put.
        let kick = match o.kind {
            EntityKind::Dome => Fx::ZERO,
            k if crate::devices::is_device(k) => kick_speed(damage * f, knockback, f) / 2,
            _ => kick_speed(damage * f, knockback, f),
        };
        if kick > Fx::ZERO {
            o.vel += kick_dir(push_dir, offset, o.resting) * kick;
            o.resting = false;
        }
        let dmg = damage * f;
        let set_off = match o.kind {
            EntityKind::Mine => dmg > Fx::ZERO,
            _ => {
                o.health -= dmg;
                o.health <= Fx::ZERO
            }
        };
        if set_off {
            world.trigger_object(oid);
        }
    }
}

/// Spawn `spec.count` objects at `at`: dropped in place, or thrown in a fan upwards at
/// `spec.speed` (jittered on the `CLUSTER` stream). Weapon-placed mines arm after a delay.
pub fn spawn_entities(
    world: &mut World,
    content: &Content,
    ctx: &EffectCtx,
    at: Vec2Fx,
    spec: &SpawnEntitySpec<Fx>,
) {
    let Some(blast) = content.weapons.id_of(&spec.blast) else {
        return;
    };
    let fuse = spec.fuse_seconds.map(crate::projectile::fuse_ticks);
    let n = spec.count.max(1) as i64;
    let mut rng = world.rng.fork(crate::rng_domains::CLUSTER);
    let origin = at - Vec2Fx::new(Fx::ZERO, crate::objects::RADIUS);
    for i in 0..n {
        let vel = if spec.speed.is_zero() {
            Vec2Fx::ZERO
        } else {
            let t = if n == 1 {
                Fx::ZERO
            } else {
                Fx::from_ratio(2 * i, n - 1) - Fx::ONE
            };
            let angle = Fx::from_int(90) + Fx::from_int(50) * t + rng.triangular(Fx::from_int(8));
            crate::firing::aim_dir(angle, 1) * spec.speed
        };
        let id = world.spawn_object(spec.entity, origin, vel, blast, false, fuse);
        // Devices (#692) belong to the placer's team and face its way.
        let facing = ctx
            .owner
            .and_then(|o| world.worms.get(o))
            .map_or(1, |w| w.motion.facing.sign() as i8);
        if let Some(o) = world.objects.get_mut(id) {
            o.owner = ctx.owner;
            o.weapon = Some(ctx.weapon);
            o.facing = facing;
        }
    }
}

fn push(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, p: &PushSpec<Fx>) {
    let dir = (p.directional && ctx.dir != Vec2Fx::ZERO).then_some(ctx.dir);
    blast(
        world,
        at,
        p.radius_px,
        p.falloff,
        Fx::ZERO,
        p.force,
        dir,
        ctx.source(),
        ctx.immune,
    );
}

fn heal(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, h: &HealSpec<Fx>) {
    let r_worm = world.rules.movement.radius;
    let team = ctx.owner.and_then(|o| world.worms.get(o)).map(|w| w.team);
    let targets: Vec<WormId> = if h.team {
        match team {
            Some(t) => team_worms(world, t).map(|(id, _)| id).collect(),
            None => Vec::new(),
        }
    } else if h.radius_px.is_zero() {
        ctx.owner.into_iter().collect()
    } else {
        world
            .worms
            .iter()
            .filter(|(_, w)| (w.pos - at).length() - r_worm <= h.radius_px)
            .map(|(id, _)| id)
            .collect()
    };
    for id in targets {
        let Some(w) = world.worms.get_mut(id) else {
            continue;
        };
        if !w.is_alive() || h.amount <= Fx::ZERO {
            continue;
        }
        w.health += h.amount;
        w.poison = Fx::ZERO; // healing cures poison
        world.events.push(SimEvent::Healed {
            worm: id,
            amount: h.amount.ceil_int().clamp(0, u16::MAX as i64) as u16,
        });
    }
}

/// Bring back the owner's last fallen teammate beside it at `hp` (#715): the nearest free
/// spot to the owner's side it faces, then the other, then above.
fn revive(world: &mut World, ctx: &EffectCtx, hp: Fx) {
    let Some(owner) = ctx.owner else {
        return;
    };
    let Some((team, pos, facing)) = world
        .worms
        .get(owner)
        .map(|w| (w.team, w.pos, w.motion.facing.sign()))
    else {
        return;
    };
    let Some(id) = world.last_fallen(team) else {
        return;
    };
    let r = world.rules.movement.radius;
    let gap = r * 3;
    let mut spot = None;
    'search: for d in 0..=TELEPORT_SEARCH {
        let d = Fx::from_int(d);
        for at in [
            Vec2Fx::new(pos.x + gap * facing, pos.y - d),
            Vec2Fx::new(pos.x - gap * facing, pos.y - d),
            Vec2Fx::new(pos.x, pos.y - gap - d),
        ] {
            if !world.terrain.circle_overlaps(at, r) {
                spot = Some(at);
                break 'search;
            }
        }
    }
    let Some(at) = spot else {
        return;
    };
    let Some(w) = world.worms.get_mut(id) else {
        return;
    };
    w.pos = at;
    w.vel = Vec2Fx::ZERO;
    w.health = hp.max(Fx::ONE);
    w.poison = Fx::ZERO;
    w.frozen_turns = 0;
    w.doom = None;
    w.motion.mode = MovementMode::Air;
    w.motion.tool = crate::worm::Tool::None;
    w.motion.peak_y = at.y;
    world.teams[team.0 as usize].fallen.retain(|&f| f != id);
    world.events.push(SimEvent::Revived { worm: id, at });
}

/// A rallying cry (#715): the owner's team deals `factor` × weapon damage for the rest of
/// the turn.
fn rally(world: &mut World, ctx: &EffectCtx, factor: Fx) {
    let Some(team) = ctx.owner.and_then(|o| world.worms.get(o)).map(|w| w.team) else {
        return;
    };
    world.turn.rally = Some(world.turn.rally.map_or(factor, |f| f.max(factor)));
    world.events.push(SimEvent::Rallied {
        team,
        percent: (factor * 100).round_int().clamp(0, u16::MAX as i64) as u16,
    });
}

/// Living worms (not `immune`) whose edge is within `radius` of `at`, in index order.
fn worms_near(world: &World, ctx: &EffectCtx, at: Vec2Fx, radius: Fx) -> Vec<WormId> {
    let r = world.rules.movement.radius;
    world
        .worms
        .iter()
        .filter(|(id, w)| {
            Some(*id) != ctx.immune && w.is_present() && (w.pos - at).length() - r <= radius
        })
        .map(|(id, _)| id)
        .collect()
}

/// Poison worms in the radius: `amount` HP at the start of every turn until healed (never
/// below 1 HP). A stronger poison replaces a weaker one.
fn poison(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, s: &StatusSpec<Fx>) {
    for id in worms_near(world, ctx, at, s.radius_px) {
        if let Some(w) = world.worms.get_mut(id) {
            if s.amount > w.poison {
                w.poison = s.amount;
                world.events.push(SimEvent::Poisoned {
                    worm: id,
                    per_turn: s.amount.ceil_int().clamp(0, u16::MAX as i64) as u16,
                });
            }
        }
    }
}

/// Freeze worms in the radius for `turns` of their own turns (they skip them).
fn freeze(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, s: &StatusSpec<Fx>) {
    // Water round the strike ices over (#689).
    crate::elements::freeze_water(world, at);
    let turns = s.turns.max(1);
    for id in worms_near(world, ctx, at, s.radius_px) {
        if let Some(w) = world.worms.get_mut(id) {
            if turns > w.frozen_turns {
                w.frozen_turns = turns;
                world.events.push(SimEvent::Frozen { worm: id, turns });
            }
        }
    }
}

/// A beam from `at` along the shot direction: every worm within reach of the line up to
/// the first terrain takes `damagePerTick × durationTicks`, applied at once.
fn beam(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, b: &BeamSpec<Fx>) {
    let dir = if ctx.dir == Vec2Fx::ZERO {
        Vec2Fx::new(Fx::ONE, Fx::ZERO)
    } else {
        ctx.dir
    };
    let mut end = at + dir * b.range_px;
    let mut on = tt_proto::RayEnd::Nothing;
    if let Some(h) = world.terrain.first_solid_along_fx(at, end) {
        end = Vec2Fx::from_ints(h.before.x, h.before.y) + Vec2Fx::new(Fx::HALF, Fx::HALF);
        on = tt_proto::RayEnd::Terrain(world.terrain.material_at(h.pixel.x, h.pixel.y));
    }
    // The beam itself, for presentation (#511).
    world.events.push(SimEvent::Ray {
        weapon: ctx.weapon,
        from: at,
        to: end,
        end: on,
    });
    let reach = world.rules.movement.radius + Fx::from_int(3);
    let total = b.damage_per_tick * b.duration_ticks as i32;
    // The worm the beam comes out of (a utility fired from the owner's centre) isn't hit by
    // it (#171). A beam starting elsewhere (a projectile's impact) still can hit its owner.
    let source = ctx.owner.filter(|o| {
        world
            .worms
            .get(*o)
            .is_some_and(|w| (w.pos - at).length() <= world.rules.movement.radius)
    });
    let ids: Vec<WormId> = world
        .worms
        .iter()
        .filter(|(id, w)| {
            Some(*id) != ctx.immune
                && Some(*id) != source
                && w.is_present()
                && crate::projectile::segment_disk(at, end - at, w.pos, reach).is_some()
        })
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        if world.friendly_spared(id, ctx.source()) {
            continue;
        }
        let hp = total * world.damage_scale(ctx.source(), id);
        if let Some(w) = world.worms.get_mut(id) {
            worm::damage(w, id, hp, ctx.source(), &mut world.events);
        }
    }
    // Lightning runs on through water and metal it ends beside (#689).
    crate::elements::conduct(world, end, total, ctx.source(), source);
    // Where it struck (lights, sound, sparks).
    world.events.push(SimEvent::Explosion {
        pos: end,
        radius: Fx::from_int(6),
        shake: Fx::from_ratio(1, 5),
        weapon: Some(ctx.weapon),
    });
}

/// Highest search distance for a free spot when teleporting, px.
const TELEPORT_SEARCH: i32 = 64;

fn teleport(world: &mut World, ctx: &EffectCtx, at: Vec2Fx) {
    let Some(id) = ctx.owner else {
        return;
    };
    let r = world.rules.movement.radius;
    // Nearest free spot: straight up first (the usual case: the cursor is on the ground),
    // then left/right at increasing distance. Fixed order, so it is deterministic.
    let free = |p: Vec2Fx| !world.terrain.circle_overlaps(p, r);
    let mut spot = None;
    'search: for d in 0..=TELEPORT_SEARCH {
        let d = Fx::from_int(d);
        for off in [
            Vec2Fx::new(Fx::ZERO, -d),
            Vec2Fx::new(-d, Fx::ZERO),
            Vec2Fx::new(d, Fx::ZERO),
        ] {
            if free(at + off) {
                spot = Some(at + off);
                break 'search;
            }
        }
    }
    let Some(to) = spot else {
        return; // fully enclosed: fizzle
    };
    let Some(w) = world.worms.get_mut(id) else {
        return;
    };
    if !w.is_alive() {
        return;
    }
    let from = w.pos;
    w.pos = to;
    w.vel = Vec2Fx::ZERO;
    w.motion.mode = MovementMode::Air;
    w.motion.peak_y = to.y; // no fall damage from the jump itself
    world
        .events
        .push(SimEvent::Teleported { worm: id, from, to });
}

fn paint(world: &mut World, ctx: &EffectCtx, at: Vec2Fx, p: &PaintSpec<Fx>) {
    let m = MaterialId(p.material_id);
    if m == tt_terrain::materials::AIR {
        return;
    }
    match p.shape {
        PaintShape::Circle { radius_px } => {
            let r = radius_px.round_int().clamp(1, 512) as u32;
            world
                .terrain
                .paint_circle(ipoint(at), r, m, PaintMode::OnlyAir);
        }
        PaintShape::Bar {
            length_px,
            thickness_px,
        } => {
            // Along the shot (a cursor girder's is its angle, #498), else level.
            let dir = if ctx.dir == Vec2Fx::ZERO {
                Vec2Fx::new(Fx::ONE, Fx::ZERO)
            } else {
                ctx.dir
            };
            let half = dir * (length_px / 2);
            let r = (thickness_px / 2).round_int().clamp(1, 128) as u32;
            world.terrain.paint_capsule(
                ipoint(at - half),
                ipoint(at + half),
                r,
                m,
                PaintMode::OnlyAir,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnPhase};
    use std::format;
    use std::path::Path;
    use std::string::String;
    use tt_content::load::{parse_weapon, read_weapons};
    use tt_proto::{Buttons, Command, PlayerId, PlayerInput, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn body(impact: &str) -> String {
        format!(
            "ProjectileSpec(sprite: \"p\", mass: 1.0, drag: 0.0, wind_factor: 0.0, \
             gravity_scale: 1.0, impact: {impact})"
        )
    }

    const BOOM: &str =
        "Explosion(ExplosionSpec(damage: 20.0, radius_px: 20.0, terrain_radius_px: 10.0, knockback: 1.0))";

    /// Shipped weapons plus test weapons given as `(id, aim, launch, effects, extra fields)`.
    fn content(extra: &[(&str, &str, &str, &str, &str)]) -> Content {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let mut defs = read_weapons(&root).expect("shipped weapons");
        for (id, aim, launch, effects, more) in extra {
            let src = format!(
                "Weapon(id: \"{id}\", name: \"{id}\", category: Utility, ammo: Infinite, \
                 uses_per_turn: 1, ends_turn: true, aim: {aim}, launch: {launch}, \
                 effects: [{effects}], {more})"
            );
            defs.push(parse_weapon(&src).expect(&src));
        }
        let effects = tt_content::load::read_effects(&root).expect("shipped effects");
        Content::build_all(&defs, &[], &effects)
            .expect("valid test content")
            .0
    }

    /// Flat soil from y = 300 down.
    fn world(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        World::with_terrain(7, c, t)
    }

    fn run(w: &mut World, c: &Content, ticks: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..ticks {
            w.step(&TickInput::empty(w.tick, 0), c);
            out.extend(w.events.drain());
        }
        out
    }

    // --- Knockback (#487) ---

    /// A blast of `damage` HP, 40 px radius, `dx` px beside a worm standing on flat ground
    /// at x = 400. Returns the world and the worm, right after the blast.
    fn blasted(damage: i32, dx: i32, knockback: Fx) -> (World, Content, WormId) {
        let c = content(&[]);
        let mut w = world(&c);
        let id = w.spawn_worm(TeamId(0), IVec2::new(400, 299), Fx::from_int(100));
        run(&mut w, &c, 5);
        let at = w.worms.get(id).expect("w").pos + Vec2Fx::from_ints(dx, 2);
        blast(
            &mut w,
            at,
            Fx::from_int(40),
            Falloff::Linear,
            Fx::from_int(damage),
            knockback,
            None,
            DamageSource::Environment,
            None,
        );
        (w, c, id)
    }

    #[test]
    fn the_scheme_scales_knockback() {
        // #574: physics.knockbackScale.
        let speed = |scale: Fx| {
            let c = content(&[]);
            let mut w = world(&c);
            w.rules.movement.knockback_scale = scale;
            let id = w.spawn_worm(TeamId(0), IVec2::new(400, 299), Fx::from_int(100));
            run(&mut w, &c, 5);
            let at = w.worms.get(id).expect("w").pos + Vec2Fx::from_ints(-6, 2);
            let r = Fx::from_int(40);
            let dmg = Fx::from_int(30);
            blast(
                &mut w,
                at,
                r,
                Falloff::Linear,
                dmg,
                Fx::ONE,
                None,
                DamageSource::Environment,
                None,
            );
            w.worms.get(id).expect("w").vel.length()
        };
        let (one, two) = (speed(Fx::ONE), speed(Fx::from_int(2)));
        let ratio = two / one;
        assert!(
            ratio > Fx::from_ratio(19, 10) && ratio < Fx::from_ratio(21, 10),
            "{ratio:?}"
        );
        assert_eq!(speed(Fx::ZERO), Fx::ZERO, "nothing is thrown");
    }

    #[test]
    fn knockback_follows_the_damage_dealt() {
        let speed = |dmg| {
            let (w, _, id) = blasted(dmg, -6, Fx::ONE);
            w.worms.get(id).expect("w").vel.length()
        };
        let (small, big) = (speed(20), speed(60));
        // Up to the knee, twice the damage throws twice as hard; past it, by its root.
        let (s15, s30) = (speed(15), speed(30));
        let lin = s30 / s15;
        assert!(
            lin > Fx::from_ratio(19, 10) && lin < Fx::from_ratio(21, 10),
            "{lin:?}"
        );
        assert!(
            big > small * 2,
            "a bigger hit throws harder: {small:?} {big:?}"
        );
        // A bazooka-sized hit at point blank throws at about 3.5 px/tick.
        assert!(speed(45) > Fx::from_int(3) && speed(45) < Fx::from_int(4));
    }

    #[test]
    fn a_burst_of_small_hits_pushes_less_than_one_big_one() {
        // Twenty 2-HP rounds (a minigun burst) used to add up to twice a bazooka's throw.
        let (mut w, _, id) = blasted(45, -6, Fx::ONE);
        let bazooka = w.worms.get(id).expect("w").vel.length();
        let (mut m, _, mid) = blasted(2, -6, Fx::from_ratio(6, 5));
        for _ in 1..20 {
            let at = m.worms.get(mid).expect("w").pos + Vec2Fx::from_ints(-6, 2);
            blast(
                &mut m,
                at,
                Fx::from_int(8),
                Falloff::Linear,
                Fx::from_int(2),
                Fx::from_ratio(6, 5),
                None,
                DamageSource::Environment,
                None,
            );
        }
        let burst = m.worms.get(mid).expect("w").vel.length();
        assert!(burst < bazooka, "burst {burst:?} vs bazooka {bazooka:?}");
        let _ = &mut w;
    }

    #[test]
    fn a_blast_overhead_still_lifts_a_standing_worm() {
        // Straight above: away-from-centre points down, into the ground.
        let (w, _, id) = blasted(40, 0, Fx::ONE);
        let worm = w.worms.get(id).expect("w");
        assert_eq!(worm.motion.mode, MovementMode::Air);
        let (_, _, id2) = blasted(40, 0, Fx::ONE);
        let _ = id2;
        // Above the worm's centre (y smaller): kick must still point up, not into the soil.
        let c = content(&[]);
        let mut w = world(&c);
        let id = w.spawn_worm(TeamId(0), IVec2::new(400, 299), Fx::from_int(100));
        run(&mut w, &c, 5);
        let at = w.worms.get(id).expect("w").pos - Vec2Fx::from_ints(1, 12);
        blast(
            &mut w,
            at,
            Fx::from_int(40),
            Falloff::Linear,
            Fx::from_int(40),
            Fx::ONE,
            None,
            DamageSource::Environment,
            None,
        );
        let v = w.worms.get(id).expect("w").vel;
        assert!(v.y < Fx::ZERO, "thrown up, not into the ground: {v:?}");
    }

    #[test]
    fn a_flung_worm_bounces_and_slides_on_before_it_stops() {
        let (mut w, c, id) = blasted(50, -8, Fx::ONE);
        let x0 = w.worms.get(id).expect("w").pos.x;
        // Find where it first touches down, then where it comes to rest.
        let mut first = None;
        for _ in 0..600 {
            let ev = run(&mut w, &c, 1);
            let worm = w.worms.get(id).expect("w");
            // The first touch after a blast costs no fall damage.
            assert!(
                !ev.iter().any(|e| matches!(
                    e,
                    SimEvent::Damaged {
                        source: DamageSource::Fall,
                        ..
                    }
                )),
                "fall damage on a short hop"
            );
            if first.is_none() && worm.motion.flung == crate::worm::Fling::Touched {
                first = Some(worm.pos.x);
            }
            if worm.motion.mode == MovementMode::Walk {
                break;
            }
        }
        let worm = w.worms.get(id).expect("w");
        assert_eq!(worm.motion.mode, MovementMode::Walk, "came to rest");
        let first = first.expect("touched down");
        assert!(first > x0, "thrown away from the blast");
        assert!(
            worm.pos.x > first + Fx::from_int(10),
            "slid on after touching down: {first:?} → {:?}",
            worm.pos.x
        );
    }

    #[test]
    fn a_worm_slides_down_a_slope_into_the_sea() {
        // A 30° slope falling to the sea on the right: a modest blast nudges the worm and
        // gravity takes it down and in.
        let c = content(&[]);
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024i32 {
            let top = if x < 300 {
                300
            } else {
                300 + (x - 300) * 58 / 100
            };
            for y in top.min(511)..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(420);
        t.finish_tick();
        let mut w = World::with_terrain(7, &c, t);
        let id = w.spawn_worm(TeamId(0), IVec2::new(320, 311), Fx::from_int(100));
        run(&mut w, &c, 10);
        assert_eq!(w.worms.get(id).expect("w").motion.mode, MovementMode::Walk);
        let at = w.worms.get(id).expect("w").pos + Vec2Fx::from_ints(-10, 0);
        blast(
            &mut w,
            at,
            Fx::from_int(30),
            Falloff::Linear,
            Fx::from_int(15),
            Fx::ONE,
            None,
            DamageSource::Environment,
            None,
        );
        run(&mut w, &c, 600);
        assert!(!w.worms.get(id).expect("w").is_alive(), "slid into the sea");
    }

    /// Prints how far each shipped weapon's blast throws a worm on flat ground (point
    /// blank, from the side): `cargo test -p tt-sim knockback_table -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn knockback_table() {
        let c = content(&[]);
        for (id, def) in c.weapons.iter() {
            for e in &def.effects {
                let EffectSpec::Explosion(x) = e else {
                    continue;
                };
                let mut w = world(&c);
                let wid = w.spawn_worm(TeamId(0), IVec2::new(300, 299), Fx::from_int(100));
                run(&mut w, &c, 5);
                let at = w.worms.get(wid).expect("w").pos + Vec2Fx::from_ints(-8, 2);
                blast(
                    &mut w,
                    at,
                    x.radius_px,
                    x.falloff,
                    x.damage,
                    x.knockback,
                    None,
                    DamageSource::Environment,
                    None,
                );
                let x0 = w.worms.get(wid).expect("w").pos.x;
                let mut air = Fx::ZERO;
                let mut ticks = 0;
                for t in 0..900 {
                    run(&mut w, &c, 1);
                    let k = w.worms.get(wid).expect("w");
                    if k.motion.flung == crate::worm::Fling::Fresh {
                        air = k.pos.x - x0;
                    }
                    if k.motion.mode == MovementMode::Walk || !k.is_alive() {
                        ticks = t;
                        break;
                    }
                }
                let k = w.worms.get(wid).expect("w");
                std::println!(
                    "{:24} dmg {:3} kb {:?}  flight {:4} px  total {:4} px  {:3} ticks",
                    def.id,
                    x.damage.round_int(),
                    x.knockback,
                    air.round_int(),
                    (k.pos.x - x0).round_int(),
                    ticks
                );
                let _ = id;
            }
        }
    }

    fn booms(ev: &[SimEvent]) -> Vec<Vec2Fx> {
        ev.iter()
            .filter_map(|e| match e {
                SimEvent::Explosion { pos, .. } => Some(*pos),
                _ => None,
            })
            .collect()
    }

    fn wid(c: &Content, s: &str) -> WeaponId {
        c.weapons.id_of(s).expect(s)
    }

    fn worm_at(w: &mut World, x: i32) -> WormId {
        w.spawn_worm(TeamId(0), IVec2::new(x, 294), Fx::from_int(100))
    }

    #[test]
    fn cluster_impact_scatters_bomblets_deterministically() {
        let c = content(&[
            (
                "blet",
                "None",
                &format!("Projectile({})", body("Detonate")),
                BOOM,
                "",
            ),
            (
                "cbomb",
                "None",
                &format!("Projectile({})", body("Cluster(spawn: \"blet\", count: 5)")),
                BOOM,
                "",
            ),
        ]);
        let go = || {
            let mut w = world(&c);
            w.spawn_projectile(
                &c,
                wid(&c, "cbomb"),
                Vec2Fx::from_ints(500, 200),
                Vec2Fx::from_ints(0, 2),
                None,
                None,
            );
            let ev = run(&mut w, &c, 300);
            (booms(&ev), w.checksum())
        };
        let (b, sum) = go();
        assert_eq!(b.len(), 6, "the bomb plus five bomblets");
        let xs: Vec<i64> = b[1..].iter().map(|p| p.x.floor_int()).collect();
        assert!(
            xs.iter().any(|&x| x < 495) && xs.iter().any(|&x| x > 505),
            "{xs:?}"
        );
        assert_eq!(go().1, sum, "deterministic");
    }

    #[test]
    fn cluster_effect_uses_its_own_speed() {
        let c = content(&[
            (
                "blet",
                "None",
                &format!("Projectile({})", body("Bounce(restitution: 0.1)")),
                BOOM,
                "fuse: Some(Fuse(seconds: 5.0)),",
            ),
            (
                "fan",
                "None",
                &format!("Projectile({})", body("Detonate")),
                "Cluster(ClusterSpec(spawn: \"blet\", count: 3, speed: 0.0, spread_deg: 0.0))",
                "",
            ),
        ]);
        let mut w = world(&c);
        w.spawn_projectile(
            &c,
            wid(&c, "fan"),
            Vec2Fx::from_ints(500, 290),
            Vec2Fx::from_ints(0, 2),
            None,
            None,
        );
        run(&mut w, &c, 30);
        let n = w.projectiles.iter().count();
        assert_eq!(n, 3, "three bomblets resting on their fuses");
    }

    #[test]
    fn dig_tunnels_then_detonates() {
        let c = content(&[(
            "drillbomb",
            "None",
            &format!(
                "Projectile({})",
                body("Dig(depth: 60.0, width_px: Some(10.0))")
            ),
            BOOM,
            "",
        )]);
        let mut w = world(&c);
        w.spawn_projectile(
            &c,
            wid(&c, "drillbomb"),
            Vec2Fx::from_ints(500, 280),
            Vec2Fx::from_ints(0, 4),
            None,
            None,
        );
        let ev = run(&mut w, &c, 120);
        let b = booms(&ev);
        assert_eq!(b.len(), 1);
        assert!(b[0].y > Fx::from_int(350), "detonated deep: {:?}", b[0]);
        assert!(!w.terrain.is_solid(500, 320), "tunnel carved");
        assert!(w.terrain.is_solid(520, 320), "tunnel is narrow");
    }

    #[test]
    fn pierce_hits_worms_on_the_way_then_detonates() {
        let c = content(&[(
            "arrow",
            "None",
            "Projectile(ProjectileSpec(sprite: \"p\", mass: 1.0, drag: 0.0, \
                 wind_factor: 0.0, gravity_scale: 0.0, impact: Pierce(count: 2)))",
            "Explosion(ExplosionSpec(damage: 10.0, radius_px: 10.0, falloff: None, \
             terrain_radius_px: 0.0))",
            "",
        )]);
        let mut w = world(&c);
        let ws: Vec<WormId> = [400, 450, 500, 550]
            .iter()
            .map(|&x| worm_at(&mut w, x))
            .collect();
        run(&mut w, &c, 30); // settle
        let y = w.worms.get(ws[0]).expect("w").pos.y;
        w.spawn_projectile(
            &c,
            wid(&c, "arrow"),
            Vec2Fx::new(Fx::from_int(350), y),
            Vec2Fx::from_ints(6, 0),
            None,
            None,
        );
        run(&mut w, &c, 60);
        let hp: Vec<i64> = ws
            .iter()
            .map(|id| w.worms.get(*id).expect("w").health.round_int())
            .collect();
        // Two passed through (hit), the third stops it, the fourth is untouched.
        assert_eq!(hp, [90, 90, 90, 100]);
        assert!(w.projectiles.is_empty());
    }

    #[test]
    fn homing_steers_to_the_target() {
        let c = content(&[(
            "homer",
            "Trajectory",
            "Projectile(ProjectileSpec(sprite: \"p\", mass: 1.0, drag: 0.0, \
                 wind_factor: 0.0, gravity_scale: 0.0, impact: Detonate))",
            &format!("Homing(HomingSpec(strength: 0.2, delay_ticks: 5)), {BOOM}"),
            "",
        )]);
        let mut w = world(&c);
        let id = w.spawn_projectile(
            &c,
            wid(&c, "homer"),
            Vec2Fx::from_ints(200, 150),
            Vec2Fx::from_ints(0, -5), // straight up, away from the target
            None,
            None,
        );
        w.projectiles.get_mut(id).expect("p").target = Some(Vec2Fx::from_ints(700, 299));
        let b = booms(&run(&mut w, &c, 600));
        assert_eq!(b.len(), 1);
        assert!(
            (b[0].x - Fx::from_int(700)).abs() < Fx::from_int(12),
            "{:?}",
            b[0]
        );
    }

    #[test]
    fn push_heal_drill_and_paint_effects() {
        let c = content(&[]);
        let mut w = world(&c);
        let a = worm_at(&mut w, 500);
        run(&mut w, &c, 30);
        let ctx = EffectCtx {
            weapon: wid(&c, "bazooka"),
            owner: Some(a),
            dir: Vec2Fx::new(Fx::ONE, Fx::ZERO),
            immune: None,
        };
        let at = w.worms.get(a).expect("a").pos;
        apply(
            &mut w,
            &c,
            &ctx,
            at,
            &EffectSpec::Heal(HealSpec {
                amount: Fx::from_int(25),
                radius_px: Fx::ZERO,
                team: false,
            }),
        );
        assert_eq!(w.worms.get(a).expect("a").health, Fx::from_int(125));
        apply(
            &mut w,
            &c,
            &ctx,
            at - Vec2Fx::from_ints(10, 0),
            &EffectSpec::Push(PushSpec {
                radius_px: Fx::from_int(30),
                force: Fx::ONE,
                falloff: Falloff::None,
                directional: true,
            }),
        );
        let wa = w.worms.get(a).expect("a");
        assert!(
            wa.vel.x > Fx::ZERO && wa.health == Fx::from_int(125),
            "pushed, unhurt"
        );
        apply(
            &mut w,
            &c,
            &ctx,
            Vec2Fx::from_ints(100, 320),
            &EffectSpec::Drill(tt_content::weapon::DrillSpec {
                length_px: Fx::from_int(80),
                radius_px: Fx::from_int(6),
                down: false,
                speed_px: None,
                damage: None,
            }),
        );
        assert!(!w.terrain.is_solid(170, 320) && w.terrain.is_solid(190, 320));
        let girder = tt_content::weapon::material_id("girder").expect("girder");
        apply(
            &mut w,
            &c,
            &EffectCtx {
                dir: Vec2Fx::ZERO,
                ..ctx
            },
            Vec2Fx::from_ints(800, 200),
            &EffectSpec::TerrainPaint(PaintSpec {
                material: "girder".into(),
                material_id: girder,
                shape: PaintShape::Bar {
                    length_px: Fx::from_int(60),
                    thickness_px: Fx::from_int(6),
                },
            }),
        );
        assert!(w.terrain.is_solid(775, 200) && w.terrain.is_solid(825, 200));
        assert!(!w.terrain.is_solid(800, 210), "a thin bar");
    }

    // ------------------------------------------------------------ through the turn loop

    struct Duel {
        c: Content,
        w: World,
        events: Vec<SimEvent>,
    }

    impl Duel {
        fn new(c: Content) -> Duel {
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
                &[IVec2::new(400, 299), IVec2::new(600, 299)],
                Fx::from_int(100),
            )
            .expect("setup");
            let mut d = Duel {
                c,
                w,
                events: Vec::new(),
            };
            d.idle(30);
            d
        }
        fn tick(&mut self, buttons: Buttons, command: Option<Command>) {
            let mut i = TickInput::empty(self.w.tick, 2);
            let me = self.w.active.map_or(0, |a| a.player.0 as usize);
            i.players[me] = PlayerInput { buttons, command };
            self.w.step(&i, &self.c);
            self.events.extend(self.w.events.drain());
        }
        fn idle(&mut self, n: u32) {
            for _ in 0..n {
                self.tick(Buttons::empty(), None);
            }
        }
        fn select(&mut self, id: &str) {
            let weapon = self.c.weapons.id_of(id).expect(id);
            self.tick(Buttons::empty(), Some(Command::SelectWeapon { weapon }));
        }
        fn me(&self) -> WormId {
            self.w.active.expect("active").worm
        }
        fn other(&self) -> WormId {
            let me = self.me();
            self.w
                .worms
                .iter()
                .map(|(id, _)| id)
                .find(|&id| id != me)
                .expect("other")
        }
    }

    #[test]
    fn cursor_teleport_moves_the_worm() {
        let mut d = Duel::new(content(&[(
            "tport",
            "FreeCursor",
            "Utility",
            "Teleport",
            "",
        )]));
        let me = d.me();
        d.select("tport");
        d.tick(
            Buttons::empty(),
            Some(Command::Target {
                at: IVec2::new(800, 305), // inside the ground: lifted out
            }),
        );
        let p = d.w.worms.get(me).expect("me").pos;
        assert!((p.x - Fx::from_int(800)).abs() < Fx::ONE, "{p:?}");
        assert!(p.y < Fx::from_int(300));
        assert!(d
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Teleported { worm, .. } if *worm == me)));
    }

    #[test]
    fn air_strike_drops_on_the_target() {
        let mut d = Duel::new(content(&[(
            "strike",
            "FreeCursor",
            &format!(
                "AirStrike(AirStrikeSpec(projectile: {}, count: 3, spacing_px: 20.0, speed: 4.0))",
                body("Detonate")
            ),
            BOOM,
            "",
        )]));
        d.select("strike");
        d.tick(Buttons::empty(), None); // no target yet: nothing happens
        assert!(d.w.projectiles.is_empty());
        d.tick(
            Buttons::empty(),
            Some(Command::Target {
                at: IVec2::new(250, 300),
            }),
        );
        assert_eq!(d.w.projectiles.iter().count(), 3);
        d.idle(200);
        let mut xs: Vec<i64> = booms(&d.events).iter().map(|p| p.x.floor_int()).collect();
        xs.sort();
        assert_eq!(xs, [230, 250, 270]);
    }

    #[test]
    fn melee_hits_the_victim_not_the_attacker() {
        let mut d = Duel::new(content(&[(
            "punch",
            "Angular(min_deg: -90.0, max_deg: 90.0)",
            "Melee(MeleeSpec(reach_px: 12.0))",
            "Explosion(ExplosionSpec(damage: 30.0, radius_px: 10.0, terrain_radius_px: 0.0, knockback: 2.0))",
            "",
        )]));
        let (me, other) = (d.me(), d.other());
        // Walk next to the other worm.
        let toward = |d: &Duel| {
            if d.w.worms.get(me).expect("me").pos.x < d.w.worms.get(other).expect("o").pos.x {
                Buttons::RIGHT
            } else {
                Buttons::LEFT
            }
        };
        for _ in 0..2000 {
            let gap = (d.w.worms.get(me).expect("me").pos.x
                - d.w.worms.get(other).expect("o").pos.x)
                .abs();
            if gap <= Fx::from_int(14) {
                break;
            }
            let b = toward(&d);
            d.tick(b, None);
        }
        d.idle(5);
        d.select("punch");
        d.tick(Buttons::FIRE, None);
        d.idle(3);
        assert_eq!(d.w.worms.get(me).expect("me").health, Fx::from_int(100));
        assert!(d.w.worms.get(other).expect("o").health < Fx::from_int(100));
    }

    #[test]
    fn placed_body_drops_at_the_feet_and_waits_for_its_fuse() {
        let mut d = Duel::new(content(&[(
            "dyn",
            "None",
            &format!("Placed({})", body("Bounce(restitution: 0.1)")),
            BOOM,
            "fuse: Some(Fuse(seconds: 2.0)),",
        )]));
        let me = d.me();
        d.select("dyn");
        d.tick(Buttons::FIRE, None);
        let (_, p) = d.w.projectiles.iter().next().expect("placed");
        let feet = d.w.worms.get(me).expect("me").pos;
        assert!((p.pos - feet).length() < Fx::from_int(4));
        assert!(
            p.vel.x.is_zero() && p.vel.length() < Fx::ONE,
            "dropped, not thrown"
        );
        d.idle(100);
        assert_eq!(booms(&d.events).len(), 0);
        d.idle(40);
        assert_eq!(booms(&d.events).len(), 1);
        assert!(
            !matches!(d.w.turn.phase, TurnPhase::Aim) || d.w.active.map(|a| a.worm) != Some(me)
        );
    }

    #[test]
    fn hitscan_pierce_hits_each_worm_in_line() {
        let c = content(&[(
            "rail",
            "Angular(min_deg: -90.0, max_deg: 90.0)",
            "Hitscan(HitscanSpec(range_px: 2000.0, pierce: 3))",
            "Explosion(ExplosionSpec(damage: 10.0, radius_px: 4.0, terrain_radius_px: 0.0))",
            "",
        )]);
        let mut w = world(&c);
        let shooter = worm_at(&mut w, 100);
        let vs: Vec<WormId> = [200, 300].iter().map(|&x| worm_at(&mut w, x)).collect();
        run(&mut w, &c, 30);
        let pos = w.worms.get(shooter).expect("s").pos;
        let d = Vec2Fx::from_ints(2000, 0);
        let hits = crate::firing::tests_ray_hits(&w, pos, d, shooter, 3);
        assert_eq!(hits.len(), 2, "two worms, then the ray leaves the map");
        let hits = crate::firing::tests_ray_hits(&w, pos, d, shooter, 0);
        assert_eq!(hits.len(), 1);
        assert!((hits[0].x - w.worms.get(vs[0]).expect("v").pos.x).abs() < Fx::from_int(6));
    }

    #[test]
    fn pneumatic_drill_digs_down_and_the_worm_drops_in() {
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        let y0 = d.w.worms.get(me).expect("me").pos.y;
        d.select("pneumatic_drill");
        d.tick(Buttons::FIRE, None);
        d.idle(90);
        let p = d.w.worms.get(me).expect("me").pos;
        assert!(
            p.y > y0 + Fx::from_int(60),
            "fell into the shaft: {:?} from {y0:?}",
            p.y
        );
        let x = p.x.floor_int() as i32;
        assert!(!d.w.terrain.is_solid(x, 340) && d.w.terrain.is_solid(x + 20, 340));
    }

    #[test]
    fn blowtorch_tunnels_level_and_scorches() {
        let mut d = Duel::new(content(&[]));
        let (me, other) = (d.me(), d.other());
        // Bury the other worm's column so the torch has terrain to cut: aim at it.
        let toward = if d.w.worms.get(me).expect("m").pos.x < d.w.worms.get(other).expect("o").pos.x
        {
            Buttons::RIGHT
        } else {
            Buttons::LEFT
        };
        d.tick(toward, None);
        d.tick(Buttons::empty(), None);
        let y = d.w.worms.get(me).expect("m").pos.y.floor_int() as i32;
        let x = d.w.worms.get(me).expect("m").pos.x.floor_int() as i32;
        for xx in (x - 120)..(x + 120) {
            if (xx - x).abs() > 10 {
                for yy in (y - 12)..=(y + 4) {
                    d.w.terrain.set(xx, yy, m::SOIL);
                }
            }
        }
        d.w.terrain.finish_tick();
        d.select("blowtorch");
        d.tick(Buttons::FIRE, None);
        d.idle(3);
        let ahead_now = if toward == Buttons::RIGHT {
            x + 40
        } else {
            x - 40
        };
        assert!(
            d.w.terrain.is_solid(ahead_now, y),
            "it digs over time (#669), not all at once"
        );
        assert!(d.w.turn.dig.is_some(), "still digging");
        d.idle(200);
        assert!(d.w.turn.dig.is_none(), "done");
        let moved = (d.w.worms.get(me).expect("m").pos.x.floor_int() as i32 - x).abs();
        assert!(moved > 90, "the mole went with the face: {moved} px");
        let ahead = if toward == Buttons::RIGHT {
            x + 80
        } else {
            x - 80
        };
        let behind = if toward == Buttons::RIGHT {
            x - 80
        } else {
            x + 80
        };
        assert!(!d.w.terrain.is_solid(ahead, y), "tunnel ahead");
        assert!(d.w.terrain.is_solid(behind, y), "nothing behind");
    }

    #[test]
    fn the_pneumatic_drill_hammers_down_over_time_and_stops_on_jump() {
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        let y0 = d.w.worms.get(me).expect("m").pos.y;
        d.select("pneumatic_drill");
        d.tick(Buttons::FIRE, None);
        d.idle(60);
        let y1 = d.w.worms.get(me).expect("m").pos.y;
        assert!(d.w.turn.dig.is_some(), "still hammering after a second");
        assert!(
            y1 - y0 > Fx::from_int(25),
            "it went down with the hole: {:?}",
            y1 - y0
        );
        // Everyone presses Jump (in Flight there's no active worm to route it by).
        let mut i = TickInput::empty(d.w.tick, 2);
        for p in &mut i.players {
            p.buttons = Buttons::JUMP;
        }
        d.w.step(&i, &d.c);
        assert!(d.w.turn.dig.is_none(), "Jump stops it");
        d.idle(60);
        let y2 = d.w.worms.get(me).expect("m").pos.y;
        assert!(y2 - y0 < Fx::from_int(75), "it stopped short of 100 px");
    }

    #[test]
    fn girders_and_bridge_kits_build_at_the_cursor() {
        let mut d = Duel::new(content(&[]));
        d.select("bridge_kit");
        for (k, x) in [200, 260, 320].into_iter().enumerate() {
            d.tick(
                Buttons::empty(),
                Some(Command::Target {
                    at: IVec2::new(x, 220),
                }),
            );
            // Each use settles back to Aim until the kit's uses run out.
            for _ in 0..200 {
                if d.w.turn.phase == TurnPhase::Aim || k == 2 {
                    break;
                }
                d.idle(1);
            }
            assert!(d.w.terrain.is_solid(x, 220), "girder {k}");
        }
        assert!(!d.w.terrain.is_solid(290, 240), "only the girders");
    }

    #[test]
    fn self_destruct_sacrifices_the_worm_and_blows_up_where_it_hits() {
        let mut d = Duel::new(content(&[]));
        let (me, other) = (d.me(), d.other());
        let toward = if d.w.worms.get(me).expect("m").pos.x < d.w.worms.get(other).expect("o").pos.x
        {
            Buttons::RIGHT
        } else {
            Buttons::LEFT
        };
        d.tick(toward, None);
        d.tick(Buttons::empty(), None);
        d.select("self_destruct");
        // Level: skims the flat ground towards the other worm, 200 px away.
        d.tick(Buttons::FIRE, None);
        assert!(
            !d.w.worms.get(me).expect("m").is_alive(),
            "the user dies at once"
        );
        assert_eq!(d.w.projectiles.iter().count(), 1, "its body flies");
        d.idle(120);
        assert!(d.w.projectiles.is_empty());
        let booms = d
            .events
            .iter()
            .filter(|e| matches!(e, SimEvent::Explosion { .. }))
            .count();
        assert_eq!(booms, 1);
        assert!(
            d.w.worms.get(other).expect("o").health < Fx::from_int(100),
            "hit"
        );
    }

    #[test]
    fn self_destruct_goes_off_by_itself_after_its_range() {
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        d.select("self_destruct");
        for _ in 0..90 {
            d.tick(Buttons::UP, None); // straight up, into the empty sky
        }
        let y0 = d.w.worms.get(me).expect("m").pos.y;
        d.tick(Buttons::FIRE, None);
        d.idle(80);
        let at = d
            .events
            .iter()
            .find_map(|e| match e {
                SimEvent::Explosion { pos, .. } => Some(*pos),
                _ => None,
            })
            .expect("went off");
        let flown = y0 - at.y;
        assert!(
            (flown - Fx::from_int(300)).abs() < Fx::from_int(10),
            "{flown:?}"
        );
    }

    #[test]
    fn movement_tools_keep_the_turn_and_a_weapon_can_follow() {
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        // Low gravity: a jump goes much higher.
        d.select("low_gravity");
        d.tick(Buttons::FIRE, None);
        assert_eq!(d.w.turn.phase, TurnPhase::Aim, "not a shot");
        assert_eq!(d.w.turn.shots, 0);
        assert!(d.w.turn.low_gravity.is_some());
        let y0 = d.w.worms.get(me).expect("m").pos.y;
        d.tick(Buttons::JUMP, None);
        let mut top = y0;
        // The crouch, then a long low-gravity flight back down (#477).
        for _ in 0..300 {
            d.tick(Buttons::empty(), None);
            top = top.min(d.w.worms.get(me).expect("m").pos.y);
        }
        assert!(
            y0 - top > Fx::from_int(50),
            "low-gravity jump: {:?}",
            y0 - top
        );
        // Still this worm's turn: pick a bazooka and fire it.
        d.select("bazooka");
        assert_eq!(d.w.turn.weapon, d.c.weapons.id_of("bazooka"));
        for _ in 0..20 {
            d.tick(Buttons::FIRE, None);
        }
        d.tick(Buttons::empty(), None);
        assert!(d
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Fired { weapon, .. }
            if Some(*weapon) == d.c.weapons.id_of("bazooka"))));
    }

    /// Presses of FIRE with a release in between, then `idle` ticks each.
    fn presses(d: &mut Duel, n: u32, idle: u32) {
        for _ in 0..n {
            d.tick(Buttons::FIRE, None);
            d.tick(Buttons::empty(), None);
            d.idle(idle);
        }
    }

    fn fired(d: &Duel, id: &str) -> usize {
        let wid = d.c.weapons.id_of(id);
        d.events
            .iter()
            .filter(|e| matches!(e, SimEvent::Fired { weapon, .. } if Some(*weapon) == wid))
            .count()
    }

    #[test]
    fn a_limited_tool_runs_out_mid_turn_and_is_deselected() {
        // #170: ammo was only checked at selection, so a Limited(2) jetpack worked 6 times.
        let mut d = Duel::new(content(&[]));
        let team = d.w.turn.team.expect("team");
        let wid = d.c.weapons.id_of("jetpack").expect("jetpack");
        let _ = d.w.ammo(&d.c, team, wid);
        d.w.teams[team.0 as usize].ammo[wid.0 as usize] = Some(2);
        d.select("jetpack");
        // A lit jetpack parks on the ground (#340): put it out with Jump between uses.
        for _ in 0..6 {
            d.tick(Buttons::FIRE, None);
            d.tick(Buttons::empty(), None);
            d.tick(Buttons::JUMP, None);
            d.idle(60);
        }
        assert_eq!(fired(&d, "jetpack"), 2, "two uses, then nothing");
        assert_eq!(d.w.ammo(&d.c, team, wid), Some(0));
        assert_eq!(d.w.turn.weapon, None, "deselected at 0");
        // Ammo gone while still selected (the gate itself, not just the deselect).
        d.w.teams[team.0 as usize].ammo[wid.0 as usize] = Some(1);
        d.select("jetpack");
        d.w.teams[team.0 as usize].ammo[wid.0 as usize] = Some(0);
        assert_eq!(d.w.turn.weapon, Some(wid));
        presses(&mut d, 2, 2);
        assert_eq!(fired(&d, "jetpack"), 2, "nothing with 0 left");
    }

    /// Pass the turn with pass turn and wait for the next one to start.
    fn pass(d: &mut Duel) {
        let team = d.w.turn.team;
        d.select("pass_turn");
        presses(d, 1, 1);
        for _ in 0..2000 {
            if d.w.turn.team != team && d.w.turn.phase == TurnPhase::Aim {
                return;
            }
            d.idle(1);
        }
        panic!("the turn didn't pass");
    }

    #[test]
    fn crate_spy_is_an_instant_action_for_this_turn() {
        // #363.
        let mut d = Duel::new(content(&[]));
        let team = d.w.turn.team.expect("team");
        let spy = d.c.weapons.id_of("crate_spy").expect("crate_spy");
        let _ = d.w.ammo(&d.c, team, spy);
        d.w.teams[team.0 as usize].ammo[spy.0 as usize] = Some(3);
        d.select("crate_spy");
        presses(&mut d, 2, 5);
        assert_eq!(fired(&d, "crate_spy"), 1, "once a turn");
        assert!(d.w.turn.crate_spy);
        assert_eq!(d.w.ammo(&d.c, team, spy), Some(2), "one spent");
        assert_eq!(d.w.turn.phase, TurnPhase::Aim, "not a shot: still aiming");
        assert_eq!(d.w.turn.shots, 0);
        // A weapon can still be picked and fired after it.
        d.select("bazooka");
        assert_eq!(d.w.turn.weapon, d.c.weapons.id_of("bazooka"));
        pass(&mut d);
        assert!(!d.w.turn.crate_spy, "for one turn only");
    }

    #[test]
    fn team_shield_halves_damage_until_the_teams_next_turn() {
        // #363.
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        let them = d.other();
        let mine = d.w.worms.get(me).expect("me").team;
        d.select("team_shield");
        presses(&mut d, 1, 5);
        assert_eq!(fired(&d, "team_shield"), 1);
        assert_eq!(d.w.turn.phase, TurnPhase::Aim, "the turn goes on");
        assert!(d
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Shielded { worm, turns: 1 } if *worm == me)));
        // On a copy: hurting the active worm would end the turn.
        let hit = |d: &mut Duel, id: WormId, hp: i32, source: DamageSource| {
            let mut w = d.w.worms.get(id).expect("w").clone();
            let before = w.health;
            let mut ev = crate::world::EventQueue::default();
            worm::damage(&mut w, id, Fx::from_int(hp), source, &mut ev);
            before - w.health
        };
        let blast = DamageSource::Weapon {
            weapon: WeaponId(0),
            by: Some(them),
        };
        assert_eq!(hit(&mut d, me, 20, blast), Fx::from_int(10), "halved");
        assert_eq!(
            hit(&mut d, them, 20, blast),
            Fx::from_int(20),
            "only my team"
        );
        assert_eq!(hit(&mut d, me, 4, DamageSource::Fall), Fx::from_int(2));
        // Using it again while it's up does nothing and costs nothing.
        let wid = d.c.weapons.id_of("team_shield").expect("ts");
        let _ = d.w.ammo(&d.c, mine, wid);
        d.w.teams[mine.0 as usize].ammo[wid.0 as usize] = Some(1);
        d.select("team_shield");
        d.w.turn.instant_uses.clear(); // as if on a later turn
        presses(&mut d, 1, 2);
        assert_eq!(fired(&d, "team_shield"), 1, "already shielded");
        assert_eq!(d.w.ammo(&d.c, mine, wid), Some(1));
        // It lasts through the other team's turn and drops as mine starts again.
        pass(&mut d);
        assert_eq!(hit(&mut d, me, 10, blast), Fx::from_int(5), "still up");
        d.events.clear();
        pass(&mut d);
        assert_eq!(d.w.worms.get(me).expect("me").shield_turns, 0);
        assert!(d
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Shielded { worm, turns: 0 } if *worm == me)));
        assert_eq!(hit(&mut d, me, 10, blast), Fx::from_int(10), "gone");
    }

    #[test]
    fn a_shield_never_saves_a_self_destruct_or_a_drowning_worm() {
        let mut d = Duel::new(content(&[]));
        d.select("team_shield");
        presses(&mut d, 1, 5);
        let me = d.me();
        let w = d.w.worms.get_mut(me).expect("me");
        let mut ev = crate::world::EventQueue::default();
        let mut half = w.clone();
        let hp = half.health;
        worm::damage(&mut half, me, hp, DamageSource::Drown, &mut ev);
        assert!(!half.is_alive(), "drowning isn't shielded");
        let source = DamageSource::Weapon {
            weapon: WeaponId(0),
            by: Some(me),
        };
        worm::sacrifice(w, me, source, &mut ev);
        assert!(!w.is_alive(), "a self-destruct gives all its health");
    }

    #[test]
    fn ends_turn_false_does_not_mean_unlimited_shots() {
        // #170: with an `endsTurn: false` override, 10 presses of health boost healed 10×.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let mut defs = read_weapons(&root).expect("shipped weapons");
        let boost = defs
            .iter_mut()
            .find(|w| w.id == "health_boost")
            .expect("health_boost");
        boost.ends_turn = false;
        let uses = boost.uses_per_turn;
        let effects = tt_content::load::read_effects(&root).expect("effects");
        let c = Content::build_all(&defs, &[], &effects).expect("content").0;
        let mut d = Duel::new(c);
        // Plenty of ammo, so only `uses_per_turn` can stop it.
        let team = d.w.turn.team.expect("team");
        let wid = d.c.weapons.id_of("health_boost").expect("boost");
        let _ = d.w.ammo(&d.c, team, wid);
        d.w.teams[team.0 as usize].ammo[wid.0 as usize] = Some(50);
        d.select("health_boost");
        presses(&mut d, 10, 90);
        assert_eq!(fired(&d, "health_boost"), uses as usize);
        assert_eq!(d.w.turn.phase, TurnPhase::Aim, "the turn didn't end");
    }

    #[test]
    fn a_tool_that_cannot_engage_costs_nothing() {
        let mut d = Duel::new(content(&[]));
        let team = d.w.turn.team.expect("team");
        // A parachute on the ground, and a rope aimed at open sky.
        for id in ["parachute", "grapple_rope"] {
            let wid = d.c.weapons.id_of(id).expect(id);
            let before = d.w.ammo(&d.c, team, wid);
            d.select(id);
            for _ in 0..90 {
                d.tick(Buttons::UP, None);
            }
            presses(&mut d, 1, 2);
            assert_eq!(fired(&d, id), 0, "{id}: no Fired");
            assert_eq!(d.w.ammo(&d.c, team, wid), before, "{id}: no ammo spent");
            assert_eq!(
                d.w.worms.get(d.me()).expect("m").motion.mode,
                MovementMode::Walk
            );
        }
        // Low gravity twice in a turn: the second press is a no-op.
        d.select("low_gravity");
        presses(&mut d, 2, 2);
        assert_eq!(fired(&d, "low_gravity"), 1);
    }

    #[test]
    fn a_beam_spares_the_worm_it_comes_out_of() {
        // #171: lightning rod took its user to 70 HP, blowtorch to 85.
        for id in ["lightning_rod", "blowtorch"] {
            let mut d = Duel::new(content(&[]));
            d.w.turn.turn_number = 20; // past the lightning rod's delay_turns
            let (me, other) = (d.me(), d.other());
            // The target 60 px in front (in reach of both), facing it.
            let my = d.w.worms.get(me).expect("me").pos;
            d.w.worms.get_mut(other).expect("o").pos = my + Vec2Fx::from_ints(60, 0);
            d.select(id);
            d.tick(Buttons::RIGHT, None);
            d.tick(Buttons::empty(), None);
            let hp = |d: &Duel, w| d.w.worms.get(w).expect("w").health;
            let (mine, theirs) = (hp(&d, me), hp(&d, other));
            d.tick(Buttons::FIRE, None);
            d.tick(Buttons::empty(), None);
            let fired = d.events.iter().any(|e| matches!(e, SimEvent::Fired { .. }));
            // The blowtorch burns its way to the target over time (#669).
            for _ in 0..120 {
                d.tick(Buttons::empty(), None);
            }
            assert!(fired, "{id} fired");
            assert_eq!(hp(&d, me), mine, "{id}: the user is unhurt");
            assert!(hp(&d, other) < theirs, "{id}: the target is hit");
        }
    }

    #[test]
    fn the_rope_catches_a_ceiling_through_the_turn_loop() {
        let mut d = Duel::new(content(&[]));
        let me = d.me();
        let x = d.w.worms.get(me).expect("m").pos.x.floor_int() as i32;
        for xx in (x - 60)..(x + 60) {
            for y in 180..200 {
                d.w.terrain.set(xx, y, m::ROCK);
            }
        }
        d.w.terrain.finish_tick();
        d.select("grapple_rope");
        for _ in 0..90 {
            d.tick(Buttons::UP, None); // aim straight up
        }
        d.tick(Buttons::FIRE, None);
        let w = d.w.worms.get(me).expect("m");
        assert_eq!(w.motion.mode, MovementMode::Rope);
        assert_eq!(d.w.turn.phase, TurnPhase::Aim);
        // Climb: ↑ shortens the line and lifts the worm off the ground.
        for _ in 0..40 {
            d.tick(Buttons::UP, None);
        }
        assert!(d.w.worms.get(me).expect("m").pos.y < Fx::from_int(260));
        // Jump lets go; the worm falls back to the ground.
        d.tick(Buttons::JUMP, None);
        d.idle(120);
        assert_eq!(
            d.w.worms.get(me).expect("m").motion.mode,
            MovementMode::Walk
        );
    }

    fn use_super(id: &str) -> Duel {
        let mut d = Duel::new(content(&[]));
        // Supers are delayed: jump ahead past every delay for the test.
        d.w.turn.turn_number = 40;
        d.select(id);
        assert_eq!(d.w.turn.weapon, d.c.weapons.id_of(id), "{id} selectable");
        d
    }

    #[test]
    fn tsunami_and_nuclear_test_raise_the_sea_and_the_nuke_poisons_all() {
        let mut d = use_super("tsunami");
        let w0 = d.w.terrain.water_level;
        d.tick(Buttons::FIRE, None);
        d.idle(200);
        assert!(
            w0 - d.w.terrain.water_level > Fx::from_int(78),
            "{:?}",
            d.w.terrain.water_level
        );
        let mut d = use_super("nuclear_test");
        d.tick(Buttons::FIRE, None);
        d.idle(5);
        assert!(
            d.w.worms.iter().all(|(_, w)| w.poison == Fx::from_int(5)),
            "everyone"
        );
    }

    #[test]
    fn wild_targets_are_clamped_near_the_map() {
        // #169: a peer could send Target at ±2³¹ and hang every peer in the strike.
        for at in [
            IVec2::new(i32::MAX - 1, i32::MIN + 1),
            IVec2::new(i32::MIN, i32::MAX),
        ] {
            let mut d = Duel::new(content(&[]));
            d.w.turn.turn_number = 40;
            d.select("brick_strike");
            d.tick(Buttons::empty(), Some(Command::Target { at }));
            let t = d.w.turn.target.unwrap_or(at);
            let m = crate::firing::TARGET_MARGIN;
            assert!(t.x.abs() <= d.w.terrain.width() as i32 + m, "{t:?}");
            assert!(t.y.abs() <= d.w.terrain.height() as i32 + m, "{t:?}");
            d.idle(600);
            assert_eq!(d.w.diagnostics.saturations, 0);
        }
    }

    #[test]
    fn pass_turn_ends_the_turn_at_once_without_retreat() {
        let mut d = Duel::new(content(&[]));
        d.select("pass_turn");
        let turn = d.w.turn.turn_number;
        d.tick(Buttons::FIRE, None);
        assert!(
            !matches!(d.w.turn.phase, crate::turn::TurnPhase::Retreat { .. }),
            "{:?}",
            d.w.turn.phase
        );
        d.idle(5);
        assert!(d.w.turn.turn_number > turn, "passed in a few ticks (#178)");
    }

    #[test]
    fn a_rolling_grenade_doesnt_spam_bounces() {
        let mut d = Duel::new(content(&[]));
        d.select("grenade");
        // A low, flat throw: it lands and rolls.
        d.w.worms.iter_mut().for_each(|(_, w)| w.aim = Fx::ZERO);
        d.tick(Buttons::FIRE, None);
        for _ in 0..12 {
            d.tick(Buttons::FIRE, None);
        }
        d.idle(400);
        let bounces = d
            .events
            .iter()
            .filter(|e| matches!(e, SimEvent::Bounced { .. }))
            .count();
        assert!(bounces >= 1, "it did bounce");
        assert!(
            bounces <= 8,
            "{bounces} Bounced events: rolling counted as bouncing"
        );
    }

    #[test]
    fn doomsday_rains_meteors_until_the_turn_ends() {
        let mut d = use_super("doomsday");
        d.tick(Buttons::FIRE, None);
        d.idle(240);
        let meteor = d.c.weapons.id_of("meteor").expect("m");
        let spawned = d
            .events
            .iter()
            .filter(
                |e| matches!(e, SimEvent::ProjectileSpawned { weapon, .. } if *weapon == meteor),
            )
            .count();
        // (A rain, not a count: how many in 4 s is the dice's, which move with the content
        // hash folded into the seed.)
        assert!(spawned >= 6, "{spawned} meteors in 4 s");
        // The meteors never hold the turn: it passes to the next team and the shower ends
        // (#167; it used to stay in Flight forever).
        let turn = d.w.turn.turn_number;
        d.idle(60 * 60);
        assert!(d.w.turn.turn_number > turn, "{:?}", d.w.turn.phase);
        assert!(d
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::EnvEnded { .. })));
    }

    #[test]
    fn flight_is_capped_even_if_something_keeps_it_busy() {
        let mut d = use_super("doomsday");
        d.select("bazooka");
        d.tick(Buttons::FIRE, None);
        d.idle(2);
        assert_eq!(d.w.turn.phase, crate::turn::TurnPhase::Flight);
        // A projectile that would never resolve (no fuse, stuck mid-air) can't hold Flight.
        let bazooka = d.c.weapons.id_of("bazooka").expect("b");
        let mut p =
            crate::entities::Projectile::new(bazooka, Vec2Fx::from_ints(10, 10), Vec2Fx::ZERO);
        p.stuck = true;
        d.w.projectiles.insert(p);
        d.idle(crate::turn::FLIGHT_CAP_TICKS + 5);
        assert_ne!(d.w.turn.phase, crate::turn::TurnPhase::Flight);
    }

    #[test]
    fn anvil_drop_smashes_down_several_times() {
        let mut d = use_super("anvil_drop");
        d.tick(
            Buttons::empty(),
            Some(Command::Target {
                at: IVec2::new(250, 300),
            }),
        );
        d.idle(400);
        let booms: Vec<Fx> = d
            .events
            .iter()
            .filter_map(|e| match e {
                SimEvent::Explosion { pos, .. } => Some(pos.y),
                _ => None,
            })
            .collect();
        assert_eq!(booms.len(), 5, "five smashes");
        assert!(
            booms.windows(2).all(|w| w[1] > w[0]),
            "each deeper: {booms:?}"
        );
    }

    #[test]
    fn earthquake_in_a_can_starts_an_earthquake() {
        let mut d = use_super("earthquake_in_a_can");
        d.tick(Buttons::FIRE, None);
        d.idle(30);
        assert!(d.events.iter().any(|e| matches!(e, SimEvent::Quake { .. })));
    }
}
