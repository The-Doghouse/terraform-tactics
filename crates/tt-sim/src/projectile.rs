//! Projectiles, impacts and explosions (CLAUDE.md §4.5).
//!
//! - **Integration**: semi-implicit Euler at the sim rate. Velocity gets gravity
//!   (`gravity_scale`), wind (`wind_factor`) and drag first, then position. Every move is
//!   a swept circle against the terrain plus a segment-vs-disk test against worms, so fast
//!   projectiles cannot tunnel (the sweep samples every ½ px).
//! - **Impact**: per weapon [`ImpactBehaviour`]. `Detonate` runs the effects on contact,
//!   `Bounce` reflects off surfaces and `Stick` stops dead, both waiting for the fuse.
//!   `Dig` flies on through terrain, carving a tunnel, until it has dug `depth` px. `Cluster`
//!   detonates, then scatters bomblets. `Pierce` runs the effects on each of `count` worms
//!   it passes, then detonates on the next worm or on terrain. `Smash` runs the effects at
//!   every contact and keeps falling (the anvil drop) until `count` smashes.
//! - **Homing**: a weapon with a `Homing` effect steers towards the target recorded at
//!   launch (the turn's cursor), turning `strength` of its velocity per tick after
//!   `delay_ticks`.
//! - **Fuse**: timed weapons detonate when their fuse runs out, wherever they are.
//! - **Detonation** runs the weapon's effects through [`crate::effects::run`].
//! - **Explosion** ([`explode`]): crater + island detachment, then for each living worm in
//!   index order: falloff damage and knockback. It emits `Explosion`, `TerrainCarved`,
//!   `Damaged` and `Died`.
//! - Projectiles leaving the world or entering water are removed (`Splash`; torpedoes,
//!   `ProjectileSpec::underwater`, swim on), and every
//!   projectile expires after [`MAX_AGE_TICKS`], so Flight always ends.

use crate::effects::{self, EffectCtx};
use crate::entities::{Projectile, Walker};
use crate::World;
use alloc::vec::Vec;
use tt_content::weapon::{
    ClusterSpec, EffectSpec, ExplosionSpec, Falloff, HomingSpec, ImpactBehaviour, ProjectileSpec,
};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, IVec2, ProjectileId, SimEvent, WeaponId, WormId};
use tt_terrain::DebrisConfig;

/// Collision radius of every projectile, px.
pub const RADIUS: Fx = Fx::from_int(2);

/// Projectiles older than this are removed (60 s), so a stuck body cannot hold Flight.
pub const MAX_AGE_TICKS: u32 = 60 * 60;

/// Ticks during which a projectile ignores the worm that fired it.
pub const OWNER_GRACE_TICKS: u32 = 6;

/// Knockback speed at the centre of a `knockback: 1.0` explosion, px/tick.
pub const KNOCKBACK_SPEED: Fx = Fx::from_int(5);

/// Below this speed after a bounce, a projectile comes to rest, px/tick.
const REST_SPEED: Fx = Fx::from_raw(1 << 29); // 0.125
/// Impact speed into a surface below which a contact is rolling, not a bounce, px/tick.
const ROLL_SPEED: Fx = Fx::HALF;

/// Default `Dig` tunnel width, px.
pub const DIG_WIDTH: Fx = Fx::from_int(12);

fn spec(content: &Content, weapon: WeaponId) -> Option<&ProjectileSpec<Fx>> {
    content.weapons.get(weapon)?.launch.projectile_spec()
}

fn homing(content: &Content, weapon: WeaponId) -> Option<&HomingSpec<Fx>> {
    content
        .weapons
        .get(weapon)?
        .effects
        .iter()
        .find_map(|e| match e {
            EffectSpec::Homing(h) => Some(h),
            _ => None,
        })
}

/// Fuse seconds → ticks (rounded to nearest).
pub fn fuse_ticks(seconds: Fx) -> u32 {
    (seconds * crate::TICKS_PER_SECOND as i32)
        .round_int()
        .clamp(0, u32::MAX as i64) as u32
}

impl World {
    /// Launch a projectile of `weapon` (its fuse defaults to the weapon's, `fuse` overrides
    /// it, e.g. from `SetFuse`). Emits `ProjectileSpawned`.
    pub fn spawn_projectile(
        &mut self,
        content: &Content,
        weapon: WeaponId,
        pos: Vec2Fx,
        vel: Vec2Fx,
        owner: Option<WormId>,
        fuse: Option<u32>,
    ) -> ProjectileId {
        let default_fuse = content
            .weapons
            .get(weapon)
            .and_then(|w| w.fuse.as_ref())
            .map(|f| fuse_ticks(f.seconds));
        let id = self.projectiles.insert(Projectile {
            weapon,
            pos,
            vel,
            age_ticks: 0,
            owner,
            fuse_ticks: fuse.or(default_fuse),
            bounces: 0,
            stuck: false,
            resting: false,
            dug: None,
            pierced: 0,
            last_hit: None,
            target: None,
            placed: false,
            weather: false,
            walker: None,
            low_bounce: false,
        });
        self.events.push(SimEvent::ProjectileSpawned { id, weapon });
        id
    }
}

/// What a moving projectile touched first.
enum Contact {
    Terrain(Option<Vec2Fx>),
    Worm(WormId),
    Object(tt_proto::ObjectId),
    Vehicle(tt_proto::VehicleId),
}

/// Earliest `t ∈ [0, 1]` at which the segment `a → a + d` comes within `r` of `c`.
pub(crate) fn segment_disk(a: Vec2Fx, d: Vec2Fx, c: Vec2Fx, r: Fx) -> Option<Fx> {
    let dd = d.dot(d);
    let ac = c - a;
    if dd.is_zero() {
        return (ac.length() <= r).then_some(Fx::ZERO);
    }
    let t = (ac.dot(d) / dd).clamp(Fx::ZERO, Fx::ONE);
    let closest = a + d * t;
    let dist2 = (closest - c).length_squared();
    let r2 = r * r;
    if dist2 > r2 {
        return None;
    }
    // Back off from the closest point to the first entry.
    let back = (r2 - dist2).sqrt() / dd.sqrt();
    Some((t - back).max(Fx::ZERO))
}

/// The turn's player steering their own walking bombs this tick (#490).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Remote {
    /// The turn's worm: its bombs listen.
    pub owner: Option<WormId>,
    /// FIRE was pressed this tick.
    pub fire: bool,
    /// ←/→ held: −1, 0 or 1.
    pub dir: i32,
}

/// Highest step a walking bomb climbs, px.
const WALK_STEP: i32 = 5;
/// Hops in about the same place before a walking bomb turns round.
const WALK_TURN_HOPS: u8 = 3;
/// Hops closer than this to the last one count as "the same place", px.
const WALK_SAME_PLACE: Fx = Fx::from_int(6);
/// Share of speed kept off a wall by a thrown walking bomb before it first lands.
const WALK_WALL_BOUNCE: Fx = Fx::from_raw((3i64 << 32) / 10);

/// Advance every projectile one tick, in index order. `wind` is the current wind
/// acceleration in px/tick² (0 until #21).
pub(crate) fn step_all(world: &mut World, content: &Content, wind: Fx, remote: Remote) {
    let ids: Vec<ProjectileId> = world.projectiles.iter().map(|(id, _)| id).collect();
    for id in ids {
        if remote.owner.is_some() && command_walker(world, content, id, remote) {
            continue; // set off by its owner
        }
        step_one(world, content, id, wind, remote.dir);
    }
}

/// The owner's FIRE for walking bomb `id`: launch it into flight, or set it off. Returns
/// whether it went off.
fn command_walker(world: &mut World, content: &Content, id: ProjectileId, r: Remote) -> bool {
    let Some(p) = world.projectiles.get(id).cloned() else {
        return false;
    };
    let Some(ProjectileSpec {
        impact: ImpactBehaviour::Walk { fly, .. },
        ..
    }) = spec(content, p.weapon)
    else {
        return false;
    };
    if !r.fire || p.owner != r.owner || p.age_ticks == 0 {
        return false;
    }
    let mut w = p
        .walker
        .unwrap_or(Walker::new(if p.vel.x < Fx::ZERO { -1 } else { 1 }));
    match fly {
        Some(f) if !w.flew => {
            // Up and forward, or on along its flight path.
            let heading = if w.grounded || p.vel.length() < Fx::HALF {
                Vec2Fx::new(Fx::from_int(w.dir as i32), -Fx::ONE).normalize_or_zero()
            } else {
                p.vel.normalize_or_zero()
            };
            w.flew = true;
            w.grounded = false;
            w.flight = Some(0);
            if let Some(slot) = world.projectiles.get_mut(id) {
                slot.walker = Some(w);
                slot.vel = heading * f.speed;
            }
            false
        }
        _ => {
            detonate(world, content, id, &p, p.pos);
            true
        }
    }
}

/// One tick of a walking bomb (#490), once it has landed: on the ground it walks on,
/// climbing small steps and following the ground down; blocked, it hops straight up and
/// keeps walking forward in the air, so it lands on the obstacle or back where it was;
/// after hopping in place a few times it turns round. It moves one axis at a time in
/// whole-pixel steps, so corners can't snag it. Returns `true` when it touched a worm and
/// went off.
fn walk(
    world: &mut World,
    content: &Content,
    id: ProjectileId,
    p: &mut Projectile,
    speed: Fx,
    hop: Fx,
    gravity: Fx,
) -> bool {
    let Some(mut w) = p.walker else {
        return false;
    };
    // Any worm but its owner sets it off on touch.
    let reach = world.rules.movement.radius + RADIUS;
    let touched = world.worms.iter().any(|(wid, o)| {
        o.is_present()
            && Some(wid) != p.owner
            && o.motion.mode != crate::worm::MovementMode::Riding
            && (o.pos - p.pos).length() <= reach
    });
    if touched {
        detonate(world, content, id, p, p.pos);
        return true;
    }
    let t = &world.terrain;
    let free = |c: Vec2Fx| !t.circle_overlaps(c, RADIUS);
    let fwd = speed * w.dir as i32;
    if w.grounded {
        let ahead = p.pos + Vec2Fx::new(fwd, Fx::ZERO);
        let step = (0..=WALK_STEP)
            .map(|up| ahead - Vec2Fx::from_ints(0, up))
            .find(|c| free(*c));
        match step {
            None => {
                // Blocked: hop, and after hopping in place a few times, turn round.
                w.blocked = if (p.pos.x - w.hop_x).abs() < WALK_SAME_PLACE {
                    w.blocked + 1
                } else {
                    1
                };
                w.hop_x = p.pos.x;
                if w.blocked >= WALK_TURN_HOPS {
                    w.dir = -w.dir;
                    w.blocked = 0;
                } else {
                    w.grounded = false;
                    p.vel = Vec2Fx::new(Fx::ZERO, -hop);
                }
            }
            Some(mut next) => {
                // Follow the ground down small steps; past them, walk off and fall.
                for _ in 0..=WALK_STEP {
                    if !free(next + Vec2Fx::from_ints(0, 1)) {
                        break;
                    }
                    next.y += Fx::ONE;
                }
                if free(next + Vec2Fx::from_ints(0, 1)) {
                    w.grounded = false;
                }
                p.vel = Vec2Fx::new(fwd, Fx::ZERO);
                p.pos = next;
            }
        }
    } else {
        // In the air: fall, still walking forward.
        p.vel = Vec2Fx::new(fwd, p.vel.y + gravity);
        let max = world.rules.movement.max_speed * 2;
        p.vel.y = p.vel.y.clamp(-max, max);
        // Vertical, then horizontal, each in steps of at most a pixel.
        let steps = |d: Fx| d.abs().ceil_int().max(1) as i32;
        let n = steps(p.vel.y);
        let dy = p.vel.y / n;
        for _ in 0..n {
            let c = p.pos + Vec2Fx::new(Fx::ZERO, dy);
            if free(c) {
                p.pos = c;
            } else {
                if dy > Fx::ZERO {
                    w.grounded = true; // landed
                }
                p.vel.y = Fx::ZERO;
                break;
            }
        }
        let n = steps(fwd);
        let dx = fwd / n;
        for _ in 0..n {
            let c = p.pos + Vec2Fx::new(dx, Fx::ZERO);
            if !free(c) {
                break;
            }
            p.pos = c;
        }
    }
    p.walker = Some(w);
    false
}

fn step_one(world: &mut World, content: &Content, id: ProjectileId, wind: Fx, steer: i32) {
    let Some(p) = world.projectiles.get(id).cloned() else {
        return;
    };
    let Some(sp) = spec(content, p.weapon).cloned() else {
        world.projectiles.remove(id); // not a projectile weapon (or content changed): drop
        return;
    };
    let mut p = p;
    p.age_ticks += 1;

    // Fuse.
    if let Some(f) = p.fuse_ticks.as_mut() {
        *f = f.saturating_sub(1);
        if *f == 0 {
            detonate(world, content, id, &p, p.pos);
            return;
        }
    }
    if p.age_ticks >= MAX_AGE_TICKS {
        world.projectiles.remove(id);
        return;
    }

    if p.resting
        && !world
            .terrain
            .circle_overlaps(p.pos + Vec2Fx::new(Fx::ZERO, Fx::ONE), RADIUS)
    {
        p.resting = false; // ground removed underneath
    }
    // A walking bomb, once landed and not flying, walks (#490).
    let walking = p.walker.is_some_and(|w| w.flight.is_none());
    if let (true, ImpactBehaviour::Walk { speed, hop, .. }) = (walking, &sp.impact) {
        let g = world.rules.movement.gravity * sp.gravity_scale * world.env_gravity();
        if walk(world, content, id, &mut p, *speed, *hop, g) {
            return;
        }
    }
    // In steered flight: no forces, ←/→ turn it, until its fuel runs out.
    let mut flying = false;
    if let (Some(mut w), ImpactBehaviour::Walk { fly: Some(f), .. }) = (p.walker, &sp.impact) {
        if let Some(flown) = w.flight {
            if f.fuel_ticks > 0 && flown >= f.fuel_ticks {
                w.flight = None; // out of fuel: falls, then walks again
            } else {
                w.flight = Some(flown + 1);
                flying = true;
                let (s, c) = f.turn_deg.deg_to_rad().sin_cos();
                let (s, c) = (s * steer, c);
                let h = p.vel.normalize_or_zero();
                let h = Vec2Fx::new(h.x * c - h.y * s, h.x * s + h.y * c);
                p.vel = h * f.speed;
            }
            p.walker = Some(w);
        }
    }
    if !(p.stuck || p.resting || walking) {
        // Semi-implicit Euler: forces → velocity → position.
        let g = world.rules.movement.gravity * sp.gravity_scale * world.env_gravity();
        // Homing in two stages (#500): ballistic for `delay_ticks`, then locked on for
        // `lock_ticks` (powered at `cruise`, if set: no gravity or wind), then ballistic again,
        // so a target that moved or hid can be missed.
        let lock = homing(content, p.weapon).zip(p.target).filter(|(h, _)| {
            p.age_ticks > h.delay_ticks
                && (h.lock_ticks == 0 || p.age_ticks <= h.delay_ticks + h.lock_ticks)
        });
        let mut lock = lock;
        if let Some((h, target)) = lock {
            if p.age_ticks == h.delay_ticks + 1 {
                world.events.push(SimEvent::HomingLocked { id, pos: p.pos });
                // A decoy (#692) near the target draws it off.
                if let Some(d) = crate::devices::decoy_for(world, p.owner, target) {
                    p.target = Some(d);
                    lock = Some((h, d));
                    world.events.push(SimEvent::Decoyed { id, at: d });
                }
            }
        }
        let powered = lock.is_some_and(|(h, _)| h.cruise.is_some());
        if !flying && !powered {
            p.vel += Vec2Fx::new(wind * sp.wind_factor, g);
            p.vel = p.vel - p.vel * sp.drag;
        }
        if let Some((h, target)) = lock {
            // Turn `strength` of the velocity towards the target, keeping speed, or easing
            // to the cruise speed under power.
            let speed = match h.cruise {
                Some(c) => p.vel.length() + (c - p.vel.length()) / 8,
                None => p.vel.length(),
            };
            let want = (target - p.pos).normalize_or_zero() * speed;
            p.vel += (want - p.vel) * h.strength;
            if h.cruise.is_some() {
                p.vel = p.vel.normalize_or_zero() * speed;
            }
        }
        let speed = p.vel.length();
        let max = world.rules.movement.max_speed * 2;
        if speed > max {
            p.vel *= max / speed;
        }
        let (from, to) = (p.pos, p.pos + p.vel);

        // Earliest contact: terrain (unless digging through it) or a worm.
        let mut best: Option<(Fx, Vec2Fx, Contact)> = if p.dug.is_some() {
            None
        } else {
            world
                .terrain
                .swept_circle(from, to, RADIUS)
                .map(|h| (h.t, h.pos, Contact::Terrain(h.normal.map(|n| n.vec))))
        };
        let reach = world.rules.movement.radius + RADIUS;
        if let Some(last) = p.last_hit {
            // Forget a pierced worm once clear of it.
            if world
                .worms
                .get(last)
                .is_none_or(|w| segment_disk(from, p.vel, w.pos, reach).is_none())
            {
                p.last_hit = None;
            }
        }
        for (wid, w) in world.worms.iter() {
            // Riders are inside their vehicle: the hull is what gets hit.
            if !w.is_present()
                || w.motion.mode == crate::worm::MovementMode::Riding
                || (p.owner == Some(wid) && p.age_ticks <= OWNER_GRACE_TICKS)
                || p.last_hit == Some(wid)
            {
                continue;
            }
            if let Some(t) = segment_disk(from, p.vel, w.pos, reach) {
                if best.as_ref().is_none_or(|(bt, _, _)| t < *bt) {
                    best = Some((t, from + p.vel * t, Contact::Worm(wid)));
                }
            }
        }

        // Mines and barrels are solid to projectiles.
        if let Some((t, oid)) = crate::objects::first_hit(world, from, p.vel, RADIUS) {
            if best.as_ref().is_none_or(|(bt, _, _)| t < *bt) {
                best = Some((t, from + p.vel * t, Contact::Object(oid)));
            }
        }
        // So are vehicles (not the one the shooter rides).
        if let Some((t, vid)) =
            crate::vehicles::first_hit(world, content, from, p.vel, RADIUS, p.owner)
        {
            if best.as_ref().is_none_or(|(bt, _, _)| t < *bt) {
                best = Some((t, from + p.vel * t, Contact::Vehicle(vid)));
            }
        }
        if let (Some(dug), ImpactBehaviour::Dig { depth, width_px }) = (p.dug, &sp.impact) {
            // Tunnelling: carve this tick's path; a worm in the way still detonates it.
            let end = best.as_ref().map_or(to, |(_, at, _)| *at);
            let width = width_px.unwrap_or(DIG_WIDTH);
            effects::carve_tunnel(world, from, end, width / 2);
            let dug = dug + (end - from).length();
            p.dug = Some(dug);
            if best.is_some() || dug >= *depth {
                detonate(world, content, id, &p, end);
                return;
            }
            best = None;
        }
        match best {
            None => p.pos = to,
            Some((_, at, contact)) => {
                p.pos = at;
                // What it touched, for the sound (#651): the solid pixel behind the contact.
                let on = match &contact {
                    Contact::Terrain(n) => {
                        let n = n.unwrap_or(Vec2Fx::new(Fx::ZERO, -Fx::ONE));
                        let probe = at - n * Fx::from_int(2);
                        let (x, y) = (probe.x.floor_int() as i32, probe.y.floor_int() as i32);
                        tt_proto::RayEnd::Terrain(world.terrain.material_at(x, y))
                    }
                    Contact::Worm(w) => tt_proto::RayEnd::Worm(*w),
                    Contact::Object(o) => tt_proto::RayEnd::Object(*o),
                    Contact::Vehicle(_) => tt_proto::RayEnd::Nothing,
                };
                let normal = match contact {
                    Contact::Terrain(n) => n,
                    Contact::Worm(w) => {
                        world.worms.get(w).map(|w| (at - w.pos).normalize_or_zero())
                    }
                    Contact::Object(o) => world
                        .objects
                        .get(o)
                        .map(|o| (at - o.pos).normalize_or_zero()),
                    Contact::Vehicle(v) => world
                        .vehicles
                        .get(v)
                        .map(|v| (at - v.pos).normalize_or_zero()),
                };
                match sp.impact {
                    ImpactBehaviour::Bounce {
                        restitution,
                        max_bounces,
                    } => {
                        let n = normal.unwrap_or(Vec2Fx::new(Fx::ZERO, -Fx::ONE));
                        let vn = p.vel.dot(n);
                        let speed = p.vel.length();
                        // Low bounce (#491): a dull thud that stays near where it lands.
                        let restitution = if p.low_bounce {
                            restitution * crate::entities::LOW_BOUNCE
                        } else {
                            restitution
                        };
                        if vn < Fx::ZERO {
                            p.vel -= n * (vn * (Fx::ONE + restitution));
                            // Rolling friction along the surface.
                            p.vel *= Fx::ONE - (Fx::ONE - restitution) / 4;
                        }
                        // A real bounce, not rolling contact along the ground: rolling must
                        // neither spam `Bounced` nor use up `max_bounces` (#178).
                        if -vn > ROLL_SPEED {
                            p.bounces += 1;
                            world.events.push(SimEvent::Bounced {
                                id,
                                pos: at,
                                speed,
                                on,
                            });
                        }
                        if max_bounces > 0 && p.bounces >= max_bounces {
                            detonate(world, content, id, &p, at);
                            return;
                        }
                        if p.vel.length() < REST_SPEED && n.y < Fx::ZERO {
                            // A round that goes off on its bounces but has no fuse (the
                            // carpet bomb's) goes off where it settles (#660): resting, it
                            // would never bounce again and would hold the turn for good.
                            if max_bounces > 0 && p.fuse_ticks.is_none() {
                                detonate(world, content, id, &p, at);
                                return;
                            }
                            p.vel = Vec2Fx::ZERO;
                            p.resting = true;
                        }
                    }
                    // A pinball (#524): off the ground it reflects at full speed, `count`
                    // times; anything else, or the next contact after, sets it off.
                    ImpactBehaviour::Ricochet { count } => {
                        let Contact::Terrain(n) = contact else {
                            detonate(world, content, id, &p, at);
                            return;
                        };
                        if p.bounces >= count {
                            detonate(world, content, id, &p, at);
                            return;
                        }
                        let n = n.unwrap_or(Vec2Fx::new(Fx::ZERO, -Fx::ONE));
                        let vn = p.vel.dot(n);
                        if vn < Fx::ZERO {
                            let speed = p.vel.length();
                            p.vel -= n * (vn * 2);
                            // Exactly the speed it came in at: no rounding drift.
                            p.vel = p.vel.normalize_or_zero() * speed;
                            p.bounces += 1;
                            world.events.push(SimEvent::Bounced {
                                id,
                                pos: at,
                                speed,
                                on,
                            });
                        }
                        // Nudge it off the surface so the next sweep starts clear.
                        p.pos = at + n / 2;
                    }
                    ImpactBehaviour::Stick => {
                        p.vel = Vec2Fx::ZERO;
                        p.stuck = true;
                        if p.fuse_ticks.is_none() {
                            detonate(world, content, id, &p, at);
                            return;
                        }
                    }
                    ImpactBehaviour::Dig { .. } if matches!(contact, Contact::Terrain(_)) => {
                        p.dug = Some(Fx::ZERO); // start tunnelling next tick
                    }
                    ImpactBehaviour::Smash { count } => {
                        // Go off here and keep falling through the crater.
                        let ctx = ctx_of(&p);
                        effects::run(world, content, &ctx, at);
                        p.pierced += 1;
                        if p.pierced >= count {
                            world.projectiles.remove(id);
                            return;
                        }
                        p.vel = Vec2Fx::new(Fx::ZERO, p.vel.y.max(Fx::from_int(3)));
                        if let Contact::Worm(w) = contact {
                            p.last_hit = Some(w);
                        }
                    }
                    ImpactBehaviour::Pierce { count } if p.pierced < count => {
                        if let Contact::Worm(w) = contact {
                            // Hit this worm and keep going.
                            p.pierced += 1;
                            p.last_hit = Some(w);
                            let ctx = ctx_of(&p);
                            effects::run(world, content, &ctx, at);
                        } else {
                            detonate(world, content, id, &p, at);
                            return;
                        }
                    }
                    ImpactBehaviour::Walk { .. } => {
                        let owner = matches!(contact, Contact::Worm(w) if Some(w) == p.owner);
                        let n = normal.unwrap_or(Vec2Fx::new(Fx::ZERO, -Fx::ONE));
                        if flying || !(matches!(contact, Contact::Terrain(_)) || owner) {
                            detonate(world, content, id, &p, at);
                            return;
                        }
                        let floor = matches!(contact, Contact::Terrain(_)) && n.y <= -Fx::HALF;
                        let dir = if p.vel.x < Fx::ZERO { -1 } else { 1 };
                        let mut w = p.walker.unwrap_or(Walker::new(dir));
                        if floor {
                            // Landed: walk on from here.
                            w.grounded = true;
                            p.vel = Vec2Fx::ZERO;
                        } else {
                            // A wall, ceiling or its owner: glance off.
                            let vn = p.vel.dot(n);
                            if vn < Fx::ZERO {
                                p.vel -= n * (vn * (Fx::ONE + WALK_WALL_BOUNCE));
                            }
                        }
                        p.walker = Some(w);
                    }
                    ImpactBehaviour::Detonate
                    | ImpactBehaviour::Dig { .. }
                    | ImpactBehaviour::Cluster { .. }
                    | ImpactBehaviour::Pierce { .. } => {
                        detonate(world, content, id, &p, at);
                        return;
                    }
                }
            }
        }
    }

    // Water and world bounds.
    let t = &world.terrain;
    let (w, h) = (
        Fx::from_int(t.width() as i32),
        Fx::from_int(t.height() as i32),
    );
    // Torpedoes (`underwater`) keep going under the sea.
    let swims = spec(content, p.weapon).is_some_and(|s| s.underwater);
    let in_sea = p.pos.y >= t.water_level && !swims;
    if in_sea || p.pos.y > h || p.pos.x < -w || p.pos.x > w * 2 {
        if in_sea {
            world.events.push(SimEvent::Splash {
                pos: p.pos,
                strength: Fx::HALF,
            });
        }
        world.projectiles.remove(id);
        return;
    }
    if let Some(slot) = world.projectiles.get_mut(id) {
        *slot = p;
    }
}

fn ctx_of(p: &Projectile) -> EffectCtx {
    EffectCtx {
        weapon: p.weapon,
        owner: p.owner,
        dir: p.vel.normalize_or_zero(),
        immune: None,
    }
}

/// Remove projectile `id` and apply its weapon's effects at `at` (then its `Cluster`
/// impact's bomblets, if any).
fn detonate(world: &mut World, content: &Content, id: ProjectileId, p: &Projectile, at: Vec2Fx) {
    world.projectiles.remove(id);
    let ctx = ctx_of(p);
    effects::run(world, content, &ctx, at);
    if let Some(ProjectileSpec {
        impact: ImpactBehaviour::Cluster { spawn, count },
        ..
    }) = spec(content, p.weapon)
    {
        let c = ClusterSpec {
            spawn: spawn.clone(),
            count: *count,
            speed: effects::IMPACT_CLUSTER_SPEED,
            spread_deg: effects::IMPACT_CLUSTER_SPREAD,
        };
        effects::cluster(world, content, &ctx, at, &c);
    }
}

/// Falloff factor in `[0, 1]` for edge distance `d` within `radius`.
pub(crate) fn falloff(kind: Falloff, d: Fx, radius: Fx) -> Fx {
    if d >= radius {
        return Fx::ZERO;
    }
    let lin = Fx::ONE - d / radius;
    match kind {
        Falloff::None => Fx::ONE,
        Falloff::Linear => lin,
        Falloff::Quadratic => lin * lin,
    }
}

/// An explosion at `at` (§4.5): crater, island detachment, damage and knockback. `immune`
/// is untouched (the attacker of a melee blow).
pub fn explode(
    world: &mut World,
    at: Vec2Fx,
    spec: &ExplosionSpec<Fx>,
    source: DamageSource,
    immune: Option<WormId>,
) {
    world.events.push(SimEvent::Explosion {
        pos: at,
        radius: spec.radius_px,
        shake: spec.shake,
        weapon: match source {
            DamageSource::Weapon { weapon, .. } => Some(weapon),
            _ => None,
        },
    });
    // A sapper leader's team digs wider (#715).
    let by = match source {
        DamageSource::Weapon { by, .. } => by,
        _ => None,
    };
    let crater = (spec.terrain_radius_px * world.crater_scale(by))
        .round_int()
        .clamp(0, 4096) as u32;
    if crater > 0 {
        // What the crater blows out may drop salvage (ADR 0005); sampled before the carve.
        let miner = match source {
            DamageSource::Weapon { by, .. } => by,
            _ => None,
        };
        crate::crafting::crater(world, at, crater, miner);
        let c = IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32);
        let region = world.terrain.carve_circle(c, crater);
        // What it cuts loose is thrown and tumbles (#520).
        world.terrain.detach_islands_blast(
            region,
            &DebrisConfig::default(),
            at,
            spec.damage.max(Fx::from_int(crater as i32)),
        );
        crate::liquid::wake_region(world, region);
        world.events.push(SimEvent::TerrainCarved {
            center: c,
            radius: crater as u16,
        });
    }
    effects::blast(
        world,
        at,
        spec.radius_px,
        spec.falloff,
        spec.damage,
        spec.knockback,
        None,
        source,
        immune,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worm::MovementMode;
    use tt_proto::{TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    fn world() -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(480);
        t.finish_tick();
        World::with_terrain(3, &content(), t)
    }

    fn run(w: &mut World, c: &Content, ticks: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..ticks {
            w.step(&TickInput::empty(w.tick, 0), c);
            out.extend(w.events.drain());
        }
        out
    }

    fn id(c: &Content, s: &str) -> WeaponId {
        c.weapons.id_of(s).expect(s)
    }

    fn worm(w: &mut World, x: i32) -> WormId {
        w.spawn_worm(TeamId(0), IVec2::new(x, 299), Fx::from_int(100))
    }

    #[test]
    fn bazooka_flies_ballistically_and_craters_the_ground() {
        let c = content();
        let mut w = world();
        w.spawn_projectile(
            &c,
            id(&c, "bazooka"),
            Vec2Fx::from_ints(100, 200),
            Vec2Fx::from_ints(6, -4),
            None,
            None,
        );
        let ev = run(&mut w, &c, 200);
        assert!(w.projectiles.is_empty());
        let boom = ev
            .iter()
            .find_map(|e| match e {
                SimEvent::Explosion { pos, .. } => Some(*pos),
                _ => None,
            })
            .expect("exploded");
        assert!(boom.x > Fx::from_int(200), "travelled right: {boom:?}");
        assert!(
            (boom.y - Fx::from_int(300)).abs() < Fx::from_int(4),
            "on the ground"
        );
        // Crater: the surface pixel under the impact is gone.
        assert!(!w.terrain.is_solid(boom.x.floor_int() as i32, 302));
    }

    #[test]
    fn direct_hit_damages_and_knocks_back_with_falloff() {
        let c = content();
        let mut w = world();
        let near = worm(&mut w, 300);
        let far = worm(&mut w, 330);
        let out = worm(&mut w, 500);
        run(&mut w, &c, 20);
        w.spawn_projectile(
            &c,
            id(&c, "bazooka"),
            Vec2Fx::from_ints(260, 294),
            Vec2Fx::from_ints(8, 0),
            None,
            None,
        );
        let ev = run(&mut w, &c, 8);
        let hp = |id| w.worms.get(id).expect("w").health;
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
        assert!(
            hp(near) <= Fx::from_int(100 - 40),
            "direct hit ≈ full damage: {:?}",
            hp(near)
        );
        assert!(hp(far) < Fx::from_int(100) && hp(far) > hp(near), "falloff");
        assert_eq!(hp(out), Fx::from_int(100), "outside the radius");
        let wn = w.worms.get(near).expect("w");
        assert_eq!(wn.motion.mode, MovementMode::Air, "knocked into the air");
        assert!(wn.vel.y < Fx::ZERO);
    }

    #[test]
    fn grenade_bounces_rests_and_detonates_on_its_fuse() {
        let c = content();
        let mut w = world();
        let g = id(&c, "grenade");
        w.spawn_projectile(
            &c,
            g,
            Vec2Fx::from_ints(100, 250),
            Vec2Fx::from_ints(3, -2),
            None,
            Some(120),
        );
        let ev = run(&mut w, &c, 119);
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Bounced { .. })));
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
        assert_eq!(w.projectiles.len(), 1);
        let p = w.projectiles.iter().next().expect("p").1.clone();
        assert!(
            p.pos.y < Fx::from_int(300) && p.pos.y > Fx::from_int(290),
            "on the ground"
        );
        let ev = run(&mut w, &c, 1);
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
        assert!(w.projectiles.is_empty());
        // Default fuse comes from content (3 s).
        let mut w2 = world();
        let p = w2.spawn_projectile(&c, g, Vec2Fx::from_ints(50, 50), Vec2Fx::ZERO, None, None);
        assert_eq!(w2.projectiles.get(p).expect("p").fuse_ticks, Some(180));
    }

    #[test]
    fn a_bouncing_round_without_a_fuse_always_goes_off() {
        // #660: a carpet bomb's bombs go off on their third bounce; one that came to rest
        // first (a soft landing, low bounce, a pit) lay there for good, holding the turn
        // until the flight cap. Every fuse-less bouncing round must end promptly.
        let c = content();
        let bouncers: Vec<WeaponId> = c
            .weapons
            .iter()
            .filter(|(_, wp)| {
                let spec = match &wp.launch {
                    tt_content::weapon::LaunchKind::Projectile(sp) => Some(sp),
                    tt_content::weapon::LaunchKind::AirStrike(a) => Some(&a.projectile),
                    _ => None,
                };
                spec.is_some_and(|sp| matches!(sp.impact, ImpactBehaviour::Bounce { .. }))
                    && wp.fuse.is_none()
            })
            .map(|(id, _)| id)
            .collect();
        assert!(bouncers.contains(&id(&c, "carpet_bomb")));
        for &wid in &bouncers {
            for (drop, low) in [(2, false), (6, false), (30, true), (2, true)] {
                let mut w = world();
                let p = w.spawn_projectile(
                    &c,
                    wid,
                    Vec2Fx::from_ints(500, 297 - drop),
                    Vec2Fx::ZERO,
                    None,
                    None,
                );
                if let Some(p) = w.projectiles.get_mut(p) {
                    p.low_bounce = low;
                }
                run(&mut w, &c, 600);
                assert!(
                    w.projectiles.is_empty(),
                    "{} dropped {drop} px (low bounce {low}) is still there after 10 s",
                    c.weapons.get(wid).map_or("?", |w| w.id.as_str())
                );
            }
        }
    }

    #[test]
    fn owner_is_not_hit_at_launch_but_others_are() {
        let c = content();
        let mut w = world();
        let me = worm(&mut w, 300);
        run(&mut w, &c, 20);
        let pos = w.worms.get(me).expect("me").pos;
        w.spawn_projectile(
            &c,
            id(&c, "bazooka"),
            pos,
            Vec2Fx::from_ints(0, -6),
            Some(me),
            None,
        );
        let ev = run(&mut w, &c, 2);
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
    }

    #[test]
    fn water_swallows_projectiles() {
        let c = content();
        let mut t = Terrain::new(512, 512, &MaterialTable::standard());
        t.water_level = Fx::from_int(400);
        t.finish_tick();
        let mut w = World::with_terrain(3, &c, t);
        w.spawn_projectile(
            &c,
            id(&c, "bazooka"),
            Vec2Fx::from_ints(100, 100),
            Vec2Fx::ZERO,
            None,
            None,
        );
        let ev = run(&mut w, &c, 200);
        assert!(w.projectiles.is_empty());
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Splash { .. })));
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
    }

    #[test]
    fn explosion_kills_and_reports_the_weapon() {
        let c = content();
        let mut w = world();
        let v = worm(&mut w, 300);
        run(&mut w, &c, 20);
        w.worms.get_mut(v).expect("v").health = Fx::from_int(10);
        let bz = id(&c, "bazooka");
        let EffectSpec::Explosion(x) = &c.weapons.get(bz).expect("bz").effects[0] else {
            panic!("bazooka explodes");
        };
        let at = w.worms.get(v).expect("v").pos;
        explode(
            &mut w,
            at,
            x,
            DamageSource::Weapon {
                weapon: bz,
                by: None,
            },
            None,
        );
        let ev: Vec<_> = w.events.drain().collect();
        assert!(ev.contains(&SimEvent::Died {
            worm: v,
            source: DamageSource::Weapon {
                weapon: bz,
                by: None
            }
        }));
        assert!(!w.worms.get(v).expect("v").is_alive());
    }

    #[test]
    fn segment_disk_finds_first_entry() {
        let t = segment_disk(
            Vec2Fx::ZERO,
            Vec2Fx::from_ints(10, 0),
            Vec2Fx::from_ints(5, 0),
            Fx::from_int(2),
        )
        .expect("hit");
        assert!(
            (t - Fx::from_ratio(3, 10)).abs() < Fx::from_ratio(1, 1_000_000),
            "{t:?}"
        );
        assert!(segment_disk(
            Vec2Fx::ZERO,
            Vec2Fx::from_ints(10, 0),
            Vec2Fx::from_ints(5, 5),
            Fx::from_int(2)
        )
        .is_none());
    }
}

#[cfg(test)]
mod wind_tests {
    use super::*;
    use tt_proto::TickInput;
    use tt_terrain::{MaterialTable, Terrain};

    fn landing_x(weapon: &str, wind: Fx) -> Fx {
        let c = tt_content::load::workspace_content();
        let mut w =
            World::with_terrain(1, &c, Terrain::new(2048, 1024, &MaterialTable::standard()));
        w.wind.current = wind;
        w.wind.target = wind;
        let id = c.weapons.id_of(weapon).expect("weapon");
        let p = w.spawn_projectile(
            &c,
            id,
            Vec2Fx::from_ints(1000, 100),
            Vec2Fx::from_ints(0, -4),
            None,
            Some(10_000),
        );
        for _ in 0..90 {
            w.step(&TickInput::empty(w.tick, 0), &c);
        }
        w.projectiles.get(p).expect("still flying").pos.x
    }

    #[test]
    fn wind_pushes_wind_affected_weapons_only() {
        let calm = landing_x("bazooka", Fx::ZERO);
        assert!(landing_x("bazooka", Fx::ONE) > calm + Fx::from_int(50));
        assert!(landing_x("bazooka", -Fx::ONE) < calm - Fx::from_int(50));
        // Grenades have wind_factor 0.
        assert_eq!(
            landing_x("grenade", Fx::ONE),
            landing_x("grenade", Fx::ZERO)
        );
    }
}
