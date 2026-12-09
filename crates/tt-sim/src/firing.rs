//! Aiming, charging and firing weapons (CLAUDE.md §4.3, §7.1).
//!
//! Runs after worm movement each tick, for the active worm only:
//! - **Select / fuse:** `SelectWeapon` and `SetFuse` from the active player (before the first
//!   shot of the turn).
//! - **Aim:** `UP`/`DOWN` (speeding up as they're held; `FINE` for precision), or `SetAim`,
//!   sets [`Worm::aim`] within
//!   the weapon's angular range. 0° is level with the facing direction, and +90° is up.
//! - **Fire:** charge weapons move Aim → Charge on the `FIRE` press, build power over
//!   `charge_ticks`, and fire on release or at full charge. Fixed-power weapons fire on the
//!   press.
//! - **Target:** the `Target` command records the turn's cursor target. A `FreeCursor`
//!   weapon fires on it at once (fixed power); `Trajectory` weapons keep it for homing and
//!   fire as usual.
//! - **Launch** (one arm per [`LaunchKind`]):
//!   - `Projectile` spawns a body at the muzzle through [`World::spawn_projectile`].
//!   - `Placed` spawns a body at the worm's feet with no launch speed.
//!   - `AirStrike` drops `count` bodies from above the map onto the target.
//!   - `Hitscan` casts `rays` (spread from the `WEAPON_SPREAD` stream) and runs the effects
//!     at each hit. A ray passes through up to `pierce` worms, hitting each.
//!   - `Melee` runs the effects `reachPx` along the aim, with the attacker immune.
//!   - `Utility` runs the effects on the worm itself (or at the target for `FreeCursor`).
//!   - `Dash` kills the firing worm and launches its body along the aim (self-destruct).
//!   - `Summon` and `VehicleEntry` are stubs: the shot is spent, nothing happens yet.
//!
//!   Effects run through [`crate::effects::run`].
//! - **Ammo / uses:** limited ammo counts down per team. After a shot, [`crate::turn::fired`]
//!   is told whether the weapon has uses left this turn.
//!
//! [`Worm::aim`]: crate::entities::Worm::aim

use crate::effects::{self, EffectCtx};
use crate::projectile::segment_disk;
use crate::turn::{self, TurnPhase};
use crate::worm::MovementMode;
use crate::World;
use alloc::vec::Vec;
use tt_content::weapon::{AimMode, Ammo, LaunchKind, ResolvedWeapon};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Buttons, Command, IVec2, RayEnd, SimEvent, TickInput, WeaponId, WormId};

/// How far outside the map a `Command::Target` may point, px (#169).
pub const TARGET_MARGIN: i32 = 256;

/// Launch speed at full power when a weapon does not set `launch_speed`, px/tick.
pub const STANDARD_LAUNCH_SPEED: Fx = Fx::from_int(12);

/// Aim speed, degrees per tick (`FINE`: a quarter of it).
pub const AIM_DEG_PER_TICK: Fx = Fx::ONE;

/// Ticks of holding ↑/↓ over which aiming speeds up from ½ to 1½ × [`AIM_DEG_PER_TICK`]
/// (#481): a tap nudges, a hold sweeps.
pub const AIM_RAMP_TICKS: u16 = 30;

/// Degrees per tick after ↑/↓ have been held `held` ticks (1 on the first).
pub fn aim_step(held: u16) -> Fx {
    let k = held.saturating_sub(1).min(AIM_RAMP_TICKS);
    AIM_DEG_PER_TICK * (Fx::HALF + Fx::from_ratio(k as i64, AIM_RAMP_TICKS as i64))
}

/// Height above the top of the map that air strikes start from, px.
const AIRSTRIKE_START: i32 = 32;

/// Muzzle distance beyond the worm's radius, px.
const MUZZLE_GAP: Fx = Fx::from_int(4);

fn aim_range(w: &ResolvedWeapon) -> (Fx, Fx) {
    match w.aim {
        AimMode::Angular { min_deg, max_deg } => (min_deg, max_deg),
        // Left/right only, or no aiming: the shot is level with the facing direction.
        AimMode::DirectionOnly | AimMode::None => (Fx::ZERO, Fx::ZERO),
        // Trajectory aims like a free angle; the cursor only picks the homing target.
        AimMode::FreeCursor | AimMode::Trajectory => (Fx::from_int(-90), Fx::from_int(90)),
    }
}

/// Unit launch direction for `aim` degrees and facing sign (y is down).
pub fn aim_dir(aim_deg: Fx, facing: i32) -> Vec2Fx {
    let v = Vec2Fx::from_angle(aim_deg.deg_to_rad());
    Vec2Fx::new(v.x * facing, -v.y)
}

/// A weapon's availability for a team ([`World::weapon_status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponStatus {
    /// Uses left (`None` = infinite).
    pub ammo: Option<u32>,
    /// Rounds until the weapon unlocks (`delay_turns`; 0 = available now).
    pub locked_rounds: u32,
}

impl WeaponStatus {
    /// Selectable now: unlocked and not out of ammo.
    pub fn usable(&self) -> bool {
        self.locked_rounds == 0 && self.ammo != Some(0)
    }
}

impl World {
    /// Ammo left for `team` (`None` = infinite), initialising the team's table on first use.
    pub fn ammo(
        &mut self,
        content: &Content,
        team: tt_proto::TeamId,
        weapon: WeaponId,
    ) -> Option<u32> {
        let t = self.teams.get_mut(team.0 as usize)?;
        if t.ammo.len() < content.weapons.len() {
            t.ammo = content
                .weapons
                .iter()
                .map(|(_, w)| match w.ammo {
                    Ammo::Infinite => None,
                    Ammo::Limited(n) => Some(n),
                })
                .collect();
            // Drafted rounds (#716).
            for w in self.teams[team.0 as usize].drafted.clone() {
                if let Some(Some(n)) = self.teams[team.0 as usize].ammo.get_mut(w.0 as usize) {
                    *n += 1;
                }
            }
            // A leader's special comes with the card (#715).
            if let Some(c) = self.leader_card(team) {
                let (special, rounds) = (c.special, c.rounds as u32);
                if let Some(a) = self.teams[team.0 as usize].ammo.get_mut(special.0 as usize) {
                    *a = Some(rounds);
                }
            }
        }
        let t = self.teams.get(team.0 as usize)?;
        t.ammo.get(weapon.0 as usize).copied().flatten()
    }

    /// Ammo and delay lock of `weapon` for `team`, without changing anything (the weapon
    /// grid reads this; selection uses the same rule).
    pub fn weapon_status(
        &self,
        content: &Content,
        team: tt_proto::TeamId,
        weapon: WeaponId,
    ) -> Option<WeaponStatus> {
        let w = content.weapons.get(weapon)?;
        let t = self.teams.get(team.0 as usize)?;
        let ammo = if t.ammo.len() >= content.weapons.len() {
            t.ammo.get(weapon.0 as usize).copied().flatten()
        } else if self.special_rounds(team, weapon) > 0 {
            Some(self.special_rounds(team, weapon))
        } else {
            let drafted = t.drafted.iter().filter(|&&d| d == weapon).count() as u32;
            match w.ammo {
                Ammo::Infinite => None,
                Ammo::Limited(n) => Some(n + drafted),
            }
        };
        let rounds = self.turn.turn_number.saturating_sub(1) / self.teams.len().max(1) as u32;
        // Artillery mode: no movement tools (none left, as far as anyone can tell).
        let ammo = if self.rules.artillery && w.category == tt_content::weapon::Category::Movement {
            Some(0)
        } else {
            ammo
        };
        Some(WeaponStatus {
            ammo,
            locked_rounds: w.delay_turns.saturating_sub(rounds),
        })
    }

    fn weapon_usable(&mut self, content: &Content, weapon: WeaponId) -> bool {
        // Riding: only the vehicle's own weapons; on foot: never a vehicle's.
        let vehicle_only = content
            .weapons
            .get(weapon)
            .is_some_and(|w| w.tags.contains(&tt_content::weapon::Tag::VehicleOnly));
        let riding = self
            .active
            .and_then(|a| self.vehicle_of(a.worm))
            .map(|(_, v)| v.kind);
        match riding {
            Some(kind) => {
                let listed = content.vehicles.get(kind.0 as usize).is_some_and(|k| {
                    content
                        .weapons
                        .get(weapon)
                        .is_some_and(|w| k.weapons.contains(&w.id))
                });
                if !listed {
                    return false;
                }
            }
            None if vehicle_only => return false,
            None => {}
        }
        // A leader's special is the leader's alone (#715).
        let special = content
            .weapons
            .get(weapon)
            .is_some_and(|w| w.tags.contains(&tt_content::weapon::Tag::Leader));
        if special {
            let ok = match (self.turn.team, self.active) {
                (Some(team), Some(a)) => self.may_use_special(team, a.worm, weapon),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        self.turn
            .team
            .and_then(|team| self.weapon_status(content, team, weapon))
            .is_some_and(|s| s.usable())
    }
}

/// Apply this tick's aiming/firing input for the active worm.
/// Cast `n` hitscan rays of `h` from the worm along `aim` with the weapon's spread (from the
/// `WEAPON_SPREAD` stream, forked once per call), running the effects where each hits.
#[allow(clippy::too_many_arguments)]
fn hitscan_rays(
    world: &mut World,
    content: &Content,
    worm_id: WormId,
    wid: WeaponId,
    h: &tt_content::weapon::HitscanSpec<Fx>,
    aim: Fx,
    facing: i32,
    n: u32,
) {
    let body = world
        .vehicle_of(worm_id)
        .map_or(world.rules.movement.radius, |(_, v)| v.radius);
    let mut rng = world.rng.fork(crate::rng_domains::WEAPON_SPREAD);
    for _ in 0..n {
        // A laser sight (#524) steadies every round.
        let jitter = if h.spread_deg.is_zero() || world.turn.laser {
            Fx::ZERO
        } else {
            rng.triangular(h.spread_deg)
        };
        let ray = aim_dir(aim + jitter, facing);
        let ctx = EffectCtx {
            weapon: wid,
            owner: Some(worm_id),
            dir: ray,
            immune: None,
        };
        // From the worm's centre, so a worm overlapping the shooter (behind the muzzle) is
        // hit too (#177); the muzzle offset is added to keep the reach.
        let Some(from) = world.worms.get(worm_id).map(|w| w.pos) else {
            return;
        };
        let reach = h.range_px + body + MUZZLE_GAP;
        let trace = ray_hits(world, from, ray * reach, worm_id, h.pierce);
        // The tracer starts at the muzzle, unless it stopped short of it (#511).
        let muzzle = from + ray * (body + MUZZLE_GAP);
        let start = if (trace.end - from).length() > body + MUZZLE_GAP {
            muzzle
        } else {
            from
        };
        world.events.push(SimEvent::Ray {
            weapon: wid,
            from: start,
            to: trace.end,
            end: trace.on,
        });
        for at in trace.hits {
            effects::run(world, content, &ctx, at);
        }
    }
}

/// The next round of a bullet burst (#453), when its interval is up. Each round is a
/// `Fired` too (a muzzle flash and a shot sound per round). The burst ends early if the
/// shooter dies or drowns.
fn step_burst(world: &mut World, content: &Content) {
    let Some(mut b) = world.turn.burst else {
        return;
    };
    let alive = world
        .worms
        .get(b.worm)
        .is_some_and(|w| w.motion.mode != crate::worm::MovementMode::Dead);
    let Some(tt_content::weapon::LaunchKind::Hitscan(h)) =
        content.weapons.get(b.weapon).map(|w| &w.launch)
    else {
        world.turn.burst = None;
        return;
    };
    if !alive || b.rays_left == 0 {
        world.turn.burst = None;
        return;
    }
    b.next_in = b.next_in.saturating_sub(1);
    if b.next_in == 0 {
        if let Some(w) = world.worms.get(b.worm) {
            let dir = aim_dir(b.aim, b.facing);
            let body = world
                .vehicle_of(b.worm)
                .map_or(world.rules.movement.radius, |(_, v)| v.radius);
            world.events.push(SimEvent::Fired {
                worm: b.worm,
                weapon: b.weapon,
                pos: w.pos + dir * (body + MUZZLE_GAP),
                dir,
            });
        }
        hitscan_rays(world, content, b.worm, b.weapon, h, b.aim, b.facing, 1);
        b.rays_left -= 1;
        b.next_in = h.interval_ticks.max(1);
    }
    world.turn.burst = (b.rays_left > 0).then_some(b);
}

/// Ticks a strike's plane flies before its first drop (#662): it comes in from off screen.
pub const PLANE_LEAD_TICKS: i32 = 110;

/// Send a plane over `target` (#662). It flies the way the shooter faces, level above the
/// map, and lets its bodies go so they land `spacing` apart centred on the target: each
/// leaves it carrying its speed, so it lets go early by as far as a body travels on the way
/// down to the ground under the target (solved in fixed point, like the flight itself,
/// without wind).
fn call_plane(
    world: &mut World,
    worm: WormId,
    weapon: tt_proto::WeaponId,
    a: &tt_content::weapon::AirStrikeSpec<Fx>,
    target: Vec2Fx,
    facing: i32,
) {
    let speed = a.plane_speed.unwrap_or(Fx::from_int(5)).max(Fx::HALF);
    let vx = if facing < 0 { -speed } else { speed };
    let y = -Fx::from_int(AIRSTRIKE_START);
    // The ground under the target: the first solid pixel down its column.
    let tx = target.x.floor_int() as i32;
    let ground = (0..world.terrain.height() as i32)
        .find(|&gy| world.terrain.solid_at(tx, gy))
        .map_or(target.y, Fx::from_int);
    // How far a body carries along the way down to it.
    let g = world.rules.movement.gravity * a.projectile.gravity_scale * world.env_gravity();
    let carry = a.carry.unwrap_or(Fx::ONE).clamp(Fx::ZERO, Fx::ONE);
    let (mut px, mut py, mut vvx, mut vvy) = (Fx::ZERO, y, speed * carry, a.speed);
    let mut ticks = 0;
    while py < ground && ticks < 1200 {
        vvy += g;
        vvx = vvx - vvx * a.projectile.drag;
        vvy = vvy - vvy * a.projectile.drag;
        px += vvx;
        py += vvy;
        ticks += 1;
    }
    let n = a.count.max(1);
    let spacing = a.spacing_px;
    let dir = if facing < 0 { -Fx::ONE } else { Fx::ONE };
    // The first body lands half the stick before the target, the way the plane comes from.
    let half = spacing * Fx::from_ratio(i64::from(n) - 1, 2);
    let first = target.x - dir * (half + px);
    let x = first - vx * Fx::from_int(PLANE_LEAD_TICKS);
    world.turn.strike = Some(crate::turn::Strike {
        worm,
        weapon,
        x,
        y,
        vx,
        first,
        spacing,
        next: 0,
        count: n,
    });
    world.events.push(SimEvent::PlanePass {
        weapon,
        from: Vec2Fx::new(x, y),
        vel: Vec2Fx::new(vx, Fx::ZERO),
    });
}

/// The plane of an air strike flies on (#662), dropping each body as it passes its mark.
fn step_strike(world: &mut World, content: &Content) {
    let Some(mut s) = world.turn.strike else {
        return;
    };
    let Some(tt_content::weapon::LaunchKind::AirStrike(a)) =
        content.weapons.get(s.weapon).map(|w| &w.launch)
    else {
        world.turn.strike = None;
        return;
    };
    s.x += s.vx;
    let dir = if s.vx < Fx::ZERO { -Fx::ONE } else { Fx::ONE };
    while s.next < s.count {
        let mark = s.first + dir * s.spacing * Fx::from_int(s.next as i32);
        if (s.x - mark) * dir < Fx::ZERO {
            break;
        }
        world.spawn_projectile(
            content,
            s.weapon,
            Vec2Fx::new(mark, s.y),
            Vec2Fx::new(
                s.vx * a.carry.unwrap_or(Fx::ONE).clamp(Fx::ZERO, Fx::ONE),
                a.speed,
            ),
            Some(s.worm),
            None,
        );
        s.next += 1;
    }
    world.turn.strike = (s.next < s.count).then_some(s);
}

/// Ticks between a dig's detach passes and its carve reports (#669).
const DIG_REPORT_TICKS: u32 = 6;
/// Ticks between a dig's hits on a mole in its face.
const DIG_HIT_TICKS: u32 = 10;
/// Ticks into a dig before FIRE or Jump stops it (so the press that began it doesn't).
const DIG_STOP_AFTER: u32 = 8;

/// A blowtorch or drill digs on (#669): its face eats `speed` px further each tick and the
/// mole moves with it. FIRE or Jump stops it early; so does ground it can't dig, or the mole
/// leaving the game. Islands come loose and the carve is reported every few ticks.
fn step_dig(world: &mut World, input: &TickInput) {
    let Some(mut d) = world.turn.dig else {
        return;
    };
    let r = world.rules.movement.radius;
    let Some(pos) = world
        .worms
        .get(d.worm)
        .filter(|w| w.is_alive() && w.motion.mode != crate::worm::MovementMode::Riding)
        .map(|w| w.pos)
    else {
        world.turn.dig = None;
        return;
    };
    // The digger's player (there's no active worm in Flight) may stop it.
    let player = world
        .worms
        .get(d.worm)
        .and_then(|w| world.teams.get(w.team.0 as usize))
        .map(|t| t.player);
    let stop = player.is_some_and(|p| {
        let now = input.get(p).buttons;
        let before = world.prev_input.get(p).buttons;
        (now & !before).intersects(Buttons::FIRE | Buttons::JUMP)
    }) && d.ticks >= DIG_STOP_AFTER;
    let step = d.speed.min(d.left);
    let next = pos + d.dir * step;
    // The face: ahead of the mole and, on a level tunnel, lifted so its floor is the mole's
    // feet and the mole walks on it.
    let lift = (d.radius - r).max(Fx::ZERO) * d.dir.x.abs();
    let face = next + d.dir * (d.radius / 2) - Vec2Fx::new(Fx::ZERO, lift);
    let fp = IVec2::new(face.x.floor_int() as i32, face.y.floor_int() as i32);
    let rr = d.radius.round_int().clamp(1, 64) as u32;
    world.terrain.carve_circle(fp, rr);
    let blocked = world.terrain.circle_overlaps(next, r - Fx::ONE);
    if !blocked {
        if let Some(w) = world.worms.get_mut(d.worm) {
            w.pos = next;
            w.vel = Vec2Fx::ZERO;
            if d.dir.x != Fx::ZERO {
                w.motion.facing = if d.dir.x < Fx::ZERO {
                    crate::worm::Facing::Left
                } else {
                    crate::worm::Facing::Right
                };
            }
        }
    }
    d.ticks += 1;
    d.left -= step;
    // Moles in the face get hurt and shoved along.
    if d.damage > Fx::ZERO && d.ticks % DIG_HIT_TICKS == 0 {
        let reach = d.radius + r;
        let ids: Vec<WormId> = world
            .worms
            .iter()
            .filter(|(id, w)| *id != d.worm && w.is_present() && (w.pos - face).length() <= reach)
            .map(|(id, _)| id)
            .collect();
        let source = tt_proto::DamageSource::Weapon {
            weapon: d.weapon,
            by: Some(d.worm),
        };
        for id in ids {
            if world.friendly_spared(id, source) {
                continue;
            }
            let hp = d.damage * DIG_HIT_TICKS as i32 * world.damage_scale(source, id);
            if let Some(w) = world.worms.get_mut(id) {
                crate::worm::damage(w, id, hp, source, &mut world.events);
                let kick = d.dir * Fx::from_int(2) - Vec2Fx::new(Fx::ZERO, Fx::from_ratio(3, 2));
                crate::worm::knock(w, kick);
            }
        }
    }
    let done = stop || blocked || d.left <= Fx::ZERO;
    if done || d.ticks % DIG_REPORT_TICKS == 0 {
        // The stretch dug since the last pass (the face's path), for loose islands.
        let back = d.speed * DIG_REPORT_TICKS as i32 + d.radius + Fx::ONE;
        let (x0, x1) = (face.x - back, face.x + back);
        let (y0, y1) = (face.y - back, face.y + back);
        let region = tt_terrain::AffectedRegion {
            min: IVec2::new(x0.floor_int() as i32, y0.floor_int() as i32),
            max: IVec2::new(x1.ceil_int() as i32, y1.ceil_int() as i32),
            changed: 1,
        };
        world
            .terrain
            .detach_islands(region, &tt_terrain::DebrisConfig::default());
        crate::liquid::wake_region(world, region);
        world.events.push(SimEvent::TerrainCarved {
            center: fp,
            radius: rr as u16,
        });
        world.events.push(SimEvent::Dug {
            worm: d.worm,
            weapon: d.weapon,
            at: face,
            dir: d.dir,
            done,
        });
    }
    world.turn.dig = (!done).then_some(d);
}

pub(crate) fn step(world: &mut World, input: &TickInput, content: &Content) {
    step_burst(world, content);
    step_strike(world, content);
    step_dig(world, input);
    let (Some(active), Some(team)) = (world.active, world.turn.team) else {
        return;
    };
    if !matches!(world.turn.phase, TurnPhase::Aim | TurnPhase::Charge) {
        return;
    }
    let me = input.get(active.player);
    let prev = world.prev_input.get(active.player).buttons;
    let pressed = me.buttons & !prev;

    // Commands.
    match &me.command {
        Some(Command::SelectWeapon { weapon })
            if world.turn.shots == 0
                && world.turn.phase == TurnPhase::Aim
                && world.weapon_usable(content, *weapon) =>
        {
            world.turn.weapon = Some(*weapon);
            world.turn.target = None;
        }
        Some(Command::Target { at }) => {
            // Any peer can send any coordinates: keep them near the map (#169), or bodies
            // spawn at ±2³¹ and terrain queries overflow.
            let (w, h) = (world.terrain.width() as i32, world.terrain.height() as i32);
            world.turn.target = Some(tt_proto::IVec2::new(
                at.x.clamp(-TARGET_MARGIN, w + TARGET_MARGIN),
                at.y.clamp(-TARGET_MARGIN, h + TARGET_MARGIN),
            ));
        }
        Some(Command::ToggleVehicle) if world.turn.phase == TurnPhase::Aim => {
            crate::vehicles::toggle(world, content, active.worm);
        }
        Some(Command::CycleVariant)
            if world.turn.phase == TurnPhase::Aim && world.vehicle_of(active.worm).is_some() =>
        {
            crate::vehicles::cycle_weapon(world, content, active.worm);
        }
        // On foot with a girder, R turns it a step (#498).
        Some(Command::CycleVariant)
            if world.turn.phase == TurnPhase::Aim
                && world.turn.weapon.is_some_and(|w| places_bar(content, w)) =>
        {
            let t = &mut world.teams[team.0 as usize];
            t.girder_step = (t.girder_step + 1) % GIRDER_STEPS;
            world.events.push(SimEvent::SettingChanged { team });
        }
        // On foot with a bouncing weapon, R toggles the team's bounce (#491).
        Some(Command::CycleVariant)
            if world.turn.phase == TurnPhase::Aim
                && world.turn.weapon.is_some_and(|w| bounces(content, w)) =>
        {
            let t = &mut world.teams[team.0 as usize];
            t.low_bounce = !t.low_bounce;
            world.events.push(SimEvent::SettingChanged { team });
        }
        Some(Command::SetFuse { seconds }) if (1..=5).contains(seconds) => {
            let adjustable = world
                .turn
                .weapon
                .and_then(|w| content.weapons.get(w))
                .and_then(|w| w.fuse.as_ref())
                .is_some_and(|f| f.adjustable);
            if adjustable {
                world.turn.fuse_seconds = *seconds;
                world.teams[team.0 as usize].fuse_seconds = *seconds; // kept (#491)
                world.events.push(SimEvent::SettingChanged { team });
            }
        }
        _ => {}
    }

    let Some(wid) = world.turn.weapon else {
        return;
    };
    let Some(weapon) = content.weapons.get(wid) else {
        return;
    };
    // Re-checked at every use, not only at selection (#170): ammo runs out mid-turn, and a
    // weapon has `uses_per_turn` shots. Tools and call-ins aren't shots, so only ammo counts.
    let not_a_shot = matches!(
        weapon.launch,
        LaunchKind::Movement(_) | LaunchKind::VehicleEntry(_)
    ) || instant(weapon);
    let instant_used = world
        .turn
        .instant_uses
        .iter()
        .filter(|&&u| u == wid)
        .count();
    let usable = world
        .weapon_status(content, team, wid)
        .is_some_and(|s| s.usable())
        && (not_a_shot || world.turn.shots < world.uses_per_turn(team, weapon))
        && (!instant(weapon) || instant_used < weapon.uses_per_turn as usize);
    let Some(worm) = world.worms.get_mut(active.worm) else {
        return;
    };
    if !worm.is_alive() {
        return;
    }

    // Aim.
    let (lo, hi) = aim_range(weapon);
    if let Some(Command::SetAim { angle }) = &me.command {
        worm.aim = Fx::from_ratio(angle.0 as i64, 100);
    }
    // A parked jetpack (lit on the ground) goes out when another weapon is picked (#340).
    let jetpack = matches!(
        weapon.launch,
        LaunchKind::Movement(tt_content::weapon::MovementSpec::Jetpack { .. })
    );
    if !jetpack
        && worm.motion.mode == MovementMode::Walk
        && matches!(worm.motion.tool, crate::worm::Tool::Jetpack { .. })
    {
        worm.motion.tool = crate::worm::Tool::None;
    }
    // On a rope or jetpack (flying or parked), ↑/↓ climb and thrust instead of aiming.
    let steering = matches!(worm.motion.mode, MovementMode::Rope | MovementMode::Jetpack)
        || matches!(worm.motion.tool, crate::worm::Tool::Jetpack { .. });
    // Shift + ↑/↓ still aims there, at the normal rate, so a shot can be lined up (#489).
    let fine = me.buttons.contains(Buttons::FINE);
    let steering = steering && !fine;
    let aiming = me.buttons.intersects(Buttons::UP | Buttons::DOWN) && !steering;
    worm.motion.aim_hold = if aiming {
        worm.motion.aim_hold.saturating_add(1)
    } else {
        0
    };
    let hanging = matches!(worm.motion.mode, MovementMode::Rope | MovementMode::Jetpack)
        || matches!(worm.motion.tool, crate::worm::Tool::Jetpack { .. });
    let step = if fine && !hanging {
        AIM_DEG_PER_TICK / 4
    } else {
        aim_step(worm.motion.aim_hold)
    };
    if me.buttons.contains(Buttons::UP) && !steering {
        worm.aim += step;
    }
    if me.buttons.contains(Buttons::DOWN) && !steering {
        worm.aim -= step;
    }
    worm.aim = worm.aim.clamp(lo, hi);

    // Vehicle call-in: on the press, on the ground; like a tool, it is not a shot.
    if let LaunchKind::VehicleEntry(spec) = &weapon.launch {
        let on_foot = worm.motion.mode == MovementMode::Walk;
        if pressed.contains(Buttons::FIRE)
            && world.turn.phase == TurnPhase::Aim
            && on_foot
            && usable
        {
            call_in(world, content, active.worm, team, wid, &spec.vehicle);
        }
        return;
    }

    // Instant utilities (crate spy, team shield): used on the press, like a tool (#363).
    if instant(weapon) {
        if pressed.contains(Buttons::FIRE) && world.turn.phase == TurnPhase::Aim && usable {
            use_instant(world, content, active.worm, team, wid);
        }
        return;
    }

    // Movement tools: used on the press, also mid-air, and never count as a shot.
    if let LaunchKind::Movement(m) = &weapon.launch {
        if pressed.contains(Buttons::FIRE) && world.turn.phase == TurnPhase::Aim && usable {
            use_tool(world, content, active.worm, team, wid, m);
        }
        return;
    }

    // Fire.
    // Weapons fire from the ground, a vehicle, or hanging on a tool (#489): a rope, a
    // jetpack or a parachute, as in Worms (drop dynamite from the rope).
    let grounded = matches!(
        worm.motion.mode,
        MovementMode::Walk
            | MovementMode::Riding
            | MovementMode::Rope
            | MovementMode::Jetpack
            | MovementMode::Parachute
    );
    let cursor = weapon.aim == AimMode::FreeCursor;
    if cursor {
        // Cursor weapons fire when the target is confirmed.
        if grounded
            && usable
            && world.turn.phase == TurnPhase::Aim
            && matches!(me.command, Some(Command::Target { .. }))
        {
            fire(world, content, active.worm, team, wid, Fx::ONE);
        }
        return;
    }
    match (&weapon.charge, world.turn.phase) {
        (Some(_), TurnPhase::Aim) if pressed.contains(Buttons::FIRE) && grounded && usable => {
            world.turn.phase = TurnPhase::Charge;
            world.turn.charge_held = 0;
        }
        // Jump or back-jump held with FIRE for two ticks takes the shot back, at no cost
        // (#491). One tick of both is not enough: lockstep merges a late release into the
        // next tick's buttons, so "release FIRE, then jump away" can arrive as one tick of
        // FIRE + JUMP, and that must still fire.
        (Some(_), TurnPhase::Charge)
            if [me.buttons, prev].iter().all(|b| {
                b.contains(Buttons::FIRE) && b.intersects(Buttons::JUMP | Buttons::BACK_JUMP)
            }) =>
        {
            world.turn.phase = TurnPhase::Aim;
            world.turn.charge_held = 0;
            world.events.push(SimEvent::ChargeCancelled { team });
        }
        (Some(c), TurnPhase::Charge) => {
            let full = c.charge_ticks.max(1);
            if me.buttons.contains(Buttons::FIRE) && world.turn.charge_held < full {
                world.turn.charge_held += 1;
            }
            if !me.buttons.contains(Buttons::FIRE) || world.turn.charge_held >= full {
                // Exact: held/full, so a full charge is exactly max_power.
                let charge = Fx::from_ratio(world.turn.charge_held as i64, full as i64);
                let power = c.min_power + (c.max_power - c.min_power) * charge;
                fire(world, content, active.worm, team, wid, power);
            }
        }
        (None, TurnPhase::Aim) if pressed.contains(Buttons::FIRE) && grounded && usable => {
            fire(world, content, active.worm, team, wid, Fx::ONE);
        }
        _ => {}
    }
}

/// The fuse the player chose for `weapon`, in ticks: the team's setting, for weapons whose
/// fuse is adjustable (#491: the setting is kept across weapons, so others ignore it).
fn chosen_fuse(weapon: &tt_content::weapon::Weapon<Fx>, seconds: u8) -> Option<u32> {
    let adjustable = weapon.fuse.as_ref().is_some_and(|f| f.adjustable);
    (adjustable && seconds > 0).then(|| seconds as u32 * crate::TICKS_PER_SECOND)
}

/// Girder angles: steps of 22.5° (#498).
pub const GIRDER_STEPS: u8 = 8;

/// The direction a girder at `step` lies along: level for 0, tilted up to the right by
/// 22.5° a step (y down), so step 4 is upright.
pub fn girder_dir(step: u8) -> Vec2Fx {
    let deg = Fx::from_ratio(45 * (step % GIRDER_STEPS) as i64, 2);
    let (s, c) = deg.deg_to_rad().sin_cos();
    Vec2Fx::new(c, -s)
}

/// Whether weapon `wid` places a bar (a girder), so R turns it (#498).
pub fn places_bar(content: &Content, wid: WeaponId) -> bool {
    content.weapons.get(wid).is_some_and(|w| {
        w.effects.iter().any(|e| {
            matches!(
                e,
                tt_content::weapon::EffectSpec::TerrainPaint(p)
                    if matches!(p.shape, tt_content::weapon::PaintShape::Bar { .. })
            )
        })
    })
}

/// Whether weapon `wid` bounces, so the bounce setting applies to it (#491).
pub fn bounces(content: &Content, wid: WeaponId) -> bool {
    content
        .weapons
        .get(wid)
        .and_then(|w| w.launch.projectile_spec())
        .is_some_and(|p| matches!(p.impact, tt_content::weapon::ImpactBehaviour::Bounce { .. }))
}

fn fire(
    world: &mut World,
    content: &Content,
    worm_id: WormId,
    team: tt_proto::TeamId,
    wid: WeaponId,
    power: Fx,
) {
    let Some(weapon) = content.weapons.get(wid) else {
        return;
    };
    let Some(worm) = world.worms.get(worm_id) else {
        return;
    };
    let dir = aim_dir(worm.aim, worm.motion.facing.sign());
    // From a vehicle, shots leave its hull.
    let body = world
        .vehicle_of(worm_id)
        .map_or(world.rules.movement.radius, |(_, v)| v.radius);
    let muzzle = worm.pos + dir * (body + MUZZLE_GAP);
    world.events.push(SimEvent::Fired {
        worm: worm_id,
        weapon: wid,
        pos: muzzle,
        dir: dir * power,
    });

    let target = world
        .turn
        .target
        .map(|t| Vec2Fx::from_ints(t.x, t.y) + Vec2Fx::new(Fx::HALF, Fx::HALF));
    let ctx = EffectCtx {
        weapon: wid,
        owner: Some(worm_id),
        dir,
        immune: None,
    };
    match &weapon.launch {
        LaunchKind::Projectile(p) => {
            let speed = p.launch_speed.unwrap_or(STANDARD_LAUNCH_SPEED);
            // A loaded weapon mod (#693) swaps in the weapon's copy, once.
            let flies = world.modded(team, wid);
            if flies != wid {
                if let Some(t) = world.teams.get_mut(team.0 as usize) {
                    t.weapon_mod = None;
                }
            }
            let flying = content.weapons.get(flies).unwrap_or(weapon);
            let fuse = chosen_fuse(flying, world.turn.fuse_seconds);
            let id = world.spawn_projectile(
                content,
                flies,
                muzzle,
                dir * (speed * power),
                Some(worm_id),
                fuse,
            );
            let low = world.teams[team.0 as usize].low_bounce && bounces(content, wid);
            if let Some(pr) = world.projectiles.get_mut(id) {
                pr.target = target;
                pr.low_bounce = low;
            }
        }
        LaunchKind::Placed(_) => {
            let facing = world
                .worms
                .get(worm_id)
                .map_or(1, |w| w.motion.facing.sign());
            let at = world.worms.get(worm_id).map_or(muzzle, |w| w.pos)
                + Vec2Fx::new(Fx::from_int(facing * 2), Fx::ZERO);
            let fuse = chosen_fuse(weapon, world.turn.fuse_seconds);
            let id = world.spawn_projectile(content, wid, at, Vec2Fx::ZERO, Some(worm_id), fuse);
            let low = world.teams[team.0 as usize].low_bounce && bounces(content, wid);
            if let Some(p) = world.projectiles.get_mut(id) {
                p.placed = true;
                p.low_bounce = low;
            }
        }
        LaunchKind::AirStrike(a) if a.plane_speed.is_some() => {
            let Some(t) = target else {
                return; // unreachable: cursor weapons fire only with a target
            };
            let facing = world
                .worms
                .get(worm_id)
                .map_or(1, |w| w.motion.facing.sign());
            call_plane(world, worm_id, wid, a, t, facing);
        }
        LaunchKind::AirStrike(a) => {
            let Some(t) = target else {
                return; // unreachable: cursor weapons fire only with a target
            };
            let n = a.count.max(1) as i32;
            for i in 0..n {
                // Centred on the target: offsets -(n-1)/2 .. (n-1)/2 spacings.
                let k = Fx::from_ratio(2 * i as i64 - (n as i64 - 1), 2);
                let at = Vec2Fx::new(t.x + a.spacing_px * k, -Fx::from_int(AIRSTRIKE_START));
                world.spawn_projectile(
                    content,
                    wid,
                    at,
                    Vec2Fx::new(Fx::ZERO, a.speed),
                    Some(worm_id),
                    None,
                );
            }
        }
        LaunchKind::Hitscan(h) => {
            let aim = world.worms.get(worm_id).map_or(Fx::ZERO, |w| w.aim);
            let facing = world
                .worms
                .get(worm_id)
                .map_or(1, |w| w.motion.facing.sign());
            let rays = h.rays.max(1);
            if h.interval_ticks > 0 && rays > 1 {
                // A burst (#453): the first round now, the rest one per interval
                // (`step_burst`), holding Flight until the last.
                hitscan_rays(world, content, worm_id, wid, h, aim, facing, 1);
                world.turn.burst = Some(crate::turn::Burst {
                    worm: worm_id,
                    weapon: wid,
                    rays_left: rays - 1,
                    next_in: h.interval_ticks,
                    aim,
                    facing,
                });
            } else {
                hitscan_rays(world, content, worm_id, wid, h, aim, facing, rays);
            }
        }
        LaunchKind::Melee(m) => {
            // It lands in front of the worm whatever the aim; the aim only sets where the
            // target flies (#500), so a high swing still hits a mole beside it.
            let (pos, facing) = world
                .worms
                .get(worm_id)
                .map_or((muzzle, 1), |w| (w.pos, w.motion.facing.sign()));
            let side = if dir.x.is_zero() {
                facing
            } else if dir.x < Fx::ZERO {
                -1
            } else {
                1
            };
            let at = pos + Vec2Fx::new(m.reach_px * side, Fx::ZERO);
            let ctx = EffectCtx {
                immune: Some(worm_id),
                ..ctx
            };
            effects::run(world, content, &ctx, at);
        }
        LaunchKind::Utility => {
            let at = match (weapon.aim == AimMode::FreeCursor, target) {
                (true, Some(t)) => t,
                _ => world.worms.get(worm_id).map_or(muzzle, |w| w.pos),
            };
            // A girder placed at the cursor lies at the team's angle (#498).
            let step = world.teams[team.0 as usize].girder_step;
            let ctx = EffectCtx {
                dir: if weapon.aim == AimMode::FreeCursor {
                    girder_dir(step)
                } else {
                    dir
                },
                ..ctx
            };
            effects::run(world, content, &ctx, at);
        }
        LaunchKind::Dash(d) => {
            // The worm gives itself: it dies here, and its body flies as the projectile.
            let start = world.worms.get(worm_id).map_or(muzzle, |w| w.pos);
            if let Some(w) = world.worms.get_mut(worm_id) {
                let source = tt_proto::DamageSource::Weapon {
                    weapon: wid,
                    by: Some(worm_id),
                };
                crate::worm::sacrifice(w, worm_id, source, &mut world.events);
            }
            let ticks = if d.speed > Fx::ZERO {
                (d.range_px / d.speed).ceil_int().clamp(1, u32::MAX as i64) as u32
            } else {
                1
            };
            world.spawn_projectile(
                content,
                wid,
                start,
                dir * d.speed,
                Some(worm_id),
                Some(ticks),
            );
        }
        // A stub: the shot is spent. (VehicleEntry is handled by `call_in`.)
        LaunchKind::Summon(_) | LaunchKind::VehicleEntry(_) => {}
        // Handled by `use_tool` (never fired as a shot).
        LaunchKind::Movement(_) => {}
    }

    // Ammo and uses.
    spend(world, content, team, wid);
    world.turn.shots += 1;
    world.turn.charge_held = 0;
    let ammo_left = world.ammo(content, team, wid) != Some(0);
    // Back to Aim if this weapon has shots left this turn, or doesn't end the turn (the worm
    // keeps control). `step` still refuses a shot past `uses_per_turn` or with no ammo, so
    // `endsTurn: false` doesn't mean unlimited shots (#170).
    let more =
        !weapon.ends_turn || (world.turn.shots < world.uses_per_turn(team, weapon) && ammo_left);
    if !more && weapon.effects.is_empty() && matches!(weapon.launch, LaunchKind::Utility) {
        // Nothing to watch and nothing to retreat from (pass turn): the turn ends now (#178).
        turn::pass(world);
        return;
    }
    turn::fired(world, more);
}

/// Spend one of `team`'s `wid`. At zero, deselect it if it is still selected (a call-in
/// selects its vehicle's weapon), so the HUD and the next press don't offer it.
fn spend(world: &mut World, content: &Content, team: tt_proto::TeamId, wid: WeaponId) {
    let _ = world.ammo(content, team, wid);
    // An engineer leader's girders are free (#715).
    if content
        .weapons
        .get(wid)
        .is_some_and(|w| world.free_use(team, w))
    {
        return;
    }
    let mut empty = false;
    if let Some(Some(n)) = world.teams[team.0 as usize].ammo.get_mut(wid.0 as usize) {
        *n = n.saturating_sub(1);
        empty = *n == 0;
    }
    if empty && world.turn.weapon == Some(wid) {
        world.turn.weapon = None;
    }
}

/// Call in a vehicle (§9.2): drop one of `vehicle` at the worm's feet, board it and spend
/// one ammo. Refused when the scheme disables vehicles or the kind is not allowed.
fn call_in(
    world: &mut World,
    content: &Content,
    worm_id: WormId,
    team: tt_proto::TeamId,
    wid: WeaponId,
    vehicle: &str,
) {
    if !world.rules.vehicles.enabled {
        return;
    }
    let allowed = content.scheme.as_ref().is_none_or(|s| {
        let kinds = &s.def.vehicles.allowed_kinds;
        kinds.is_empty() || kinds.iter().any(|k| k == vehicle)
    });
    let (Some(kind), Some(w), true) = (
        content.vehicle_id(vehicle),
        world.worms.get(worm_id),
        allowed,
    ) else {
        return;
    };
    let mut feet = w.pos + Vec2Fx::new(Fx::ZERO, world.rules.movement.radius);
    // A submarine is launched into the nearest open sea, not at the worm's feet. With no
    // sea deep enough, the call-in can't engage and costs nothing.
    if let Some(k) = content.vehicles.get(kind as usize) {
        if matches!(k.movement, tt_content::vehicle::Movement::Submarine { .. }) {
            match crate::vehicles::sea_launch_point(&world.terrain, w.pos.x, k.radius_px) {
                Some(centre) => feet = centre + Vec2Fx::new(Fx::ZERO, k.radius_px),
                None => return,
            }
        }
    }
    let Some(id) = world.spawn_vehicle(content, tt_proto::VehicleKindId(kind), feet) else {
        return;
    };
    world.board(content, worm_id, id);
    spend(world, content, team, wid);
}

/// Use a movement tool (§7.3): enter its mode and spend one ammo. The turn stays in Aim with
/// the worm under control, so a weapon can still be chosen and fired afterwards. A tool that
/// can't engage (a rope that hits nothing, a parachute on the ground) costs nothing and
/// emits nothing (#170).
/// A Utility that doesn't end the turn is an instant action (#363): used on the press, not
/// a shot, and the worm keeps control. The validator allows only own-side effects there.
pub fn instant(weapon: &tt_content::weapon::Weapon<Fx>) -> bool {
    matches!(weapon.launch, LaunchKind::Utility) && !weapon.ends_turn
}

/// Use an instant utility: its effects run on the user at once. Refused at no cost when
/// none of them would do anything (crate spy already on, the team already shielded as
/// long, a healthy worm), like a tool that can't engage.
fn use_instant(
    world: &mut World,
    content: &Content,
    worm_id: WormId,
    team: tt_proto::TeamId,
    wid: WeaponId,
) {
    let Some(weapon) = content.weapons.get(wid) else {
        return;
    };
    let Some(w) = world.worms.get(worm_id) else {
        return;
    };
    let (pos, dir) = (w.pos, aim_dir(w.aim, w.motion.facing.sign()));
    if !weapon
        .effects
        .iter()
        .any(|e| effects::would_act(world, worm_id, e))
    {
        return;
    }
    world.events.push(SimEvent::Fired {
        worm: worm_id,
        weapon: wid,
        pos,
        dir,
    });
    let ctx = EffectCtx {
        weapon: wid,
        owner: Some(worm_id),
        dir,
        immune: None,
    };
    effects::run(world, content, &ctx, pos);
    spend(world, content, team, wid);
    world.turn.instant_uses.push(wid);
}

fn use_tool(
    world: &mut World,
    content: &Content,
    worm_id: WormId,
    team: tt_proto::TeamId,
    wid: WeaponId,
    spec: &tt_content::weapon::MovementSpec<Fx>,
) {
    use crate::worm::ToolUse;
    use tt_content::weapon::MovementSpec as M;
    let Some(w) = world.worms.get(worm_id) else {
        return;
    };
    let (pos, dir) = (w.pos, aim_dir(w.aim, w.motion.facing.sign()));
    let tool = match spec {
        M::Rope {
            max_length_px,
            climb_speed,
        } => {
            let anchor = world
                .terrain
                .first_solid_along_fx(pos, pos + dir * *max_length_px)
                .map(|h| {
                    Vec2Fx::from_ints(h.before.x, h.before.y) + Vec2Fx::new(Fx::HALF, Fx::HALF)
                });
            Some(ToolUse::Rope {
                anchor,
                max: *max_length_px,
                climb: *climb_speed,
            })
        }
        M::Bungee { rest_length_px } => Some(ToolUse::Bungee(*rest_length_px)),
        M::Jetpack { fuel_ticks, thrust } => Some(ToolUse::Jetpack {
            fuel: *fuel_ticks,
            thrust: *thrust,
        }),
        M::Parachute { fall_speed } => Some(ToolUse::Parachute(*fall_speed)),
        M::LowGravity { scale } => {
            if world.turn.low_gravity.is_some() {
                return; // already on this turn
            }
            world.turn.low_gravity = Some(*scale);
            None
        }
    };
    let engaged = match (tool, world.worms.get_mut(worm_id)) {
        (Some(t), Some(w)) => crate::worm::enter_tool(w, t),
        (Some(_), None) => false,
        (None, _) => true, // low gravity: a turn-wide effect, already applied
    };
    if !engaged {
        return;
    }
    world.events.push(SimEvent::Fired {
        worm: worm_id,
        weapon: wid,
        pos,
        dir,
    });
    spend(world, content, team, wid);
}

/// A traced ray: the points its effects run at, and where and on what it ended (#511).
struct RayTrace {
    hits: Vec<Vec2Fx>,
    end: Vec2Fx,
    on: RayEnd,
}

/// Where a ray from `from` along `d` hits: each living worm other than the shooter it passes
/// (at most `pierce + 1`, nearest first), up to the first terrain or map object. If the ray stops at
/// terrain before using up its hits, the terrain point is included last.
fn ray_hits(world: &World, from: Vec2Fx, d: Vec2Fx, shooter: WormId, pierce: u32) -> RayTrace {
    let len = d.length();
    let terrain: Option<(Fx, RayEnd)> =
        world.terrain.first_solid_along_fx(from, from + d).map(|h| {
            let p = Vec2Fx::from_ints(h.before.x, h.before.y) + Vec2Fx::new(Fx::HALF, Fx::HALF);
            let t = if len.is_zero() {
                Fx::ZERO
            } else {
                ((p - from).length() / len).min(Fx::ONE)
            };
            (
                t,
                RayEnd::Terrain(world.terrain.material_at(h.pixel.x, h.pixel.y)),
            )
        });
    // Objects stop a ray like terrain does (the effects then hit them).
    let object =
        crate::objects::first_hit(world, from, d, Fx::ZERO).map(|(t, o)| (t, RayEnd::Object(o)));
    let stop = match (terrain, object) {
        (Some(w), Some(o)) => Some(if o.0 < w.0 { o } else { w }),
        (w, o) => w.or(o),
    };
    let wall = stop.map(|(t, _)| t);
    let r = world.rules.movement.radius;
    let mut worms: Vec<(Fx, u32)> = world
        .worms
        .iter()
        .filter(|(id, w)| *id != shooter && w.is_alive())
        .filter_map(|(id, w)| segment_disk(from, d, w.pos, r).map(|t| (t, id.0.index)))
        .filter(|(t, _)| wall.is_none_or(|b| *t < b))
        .collect();
    // Nearest first; ties by worm index (deterministic).
    worms.sort();
    let max = pierce as usize + 1;
    let mut out: Vec<Vec2Fx> = worms.iter().take(max).map(|(t, _)| from + d * *t).collect();
    // Where it ended, for presentation only: its last pierce, else what stopped it.
    let (mut end, mut on) = (from + d, RayEnd::Nothing);
    if out.len() == max {
        if let Some((t, i)) = worms.get(max - 1) {
            end = from + d * *t;
            on = world
                .worms
                .iter()
                .find(|(id, _)| id.0.index == *i)
                .map_or(RayEnd::Nothing, |(id, _)| RayEnd::Worm(id));
        }
    }
    if out.len() < max {
        if let Some((t, what)) = stop {
            out.push(from + d * t);
            end = from + d * t;
            on = what;
        }
    }
    RayTrace { hits: out, end, on }
}

/// Test hook for [`ray_hits`].
#[cfg(test)]
pub(crate) fn tests_ray_hits(
    world: &World,
    from: Vec2Fx,
    d: Vec2Fx,
    shooter: WormId,
    pierce: u32,
) -> Vec<Vec2Fx> {
    ray_hits(world, from, d, shooter, pierce).hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnPhase};
    use tt_proto::{IVec2, PlayerId, PlayerInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    /// Flat ground at y = 300; two teams of one worm, 200 px apart.
    fn duel(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        let mut w = World::with_terrain(5, c, t);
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
        w
    }

    struct Pad<'a> {
        w: &'a mut World,
        c: &'a Content,
        events: Vec<SimEvent>,
    }

    impl Pad<'_> {
        fn me(&self) -> usize {
            // While a shot flies `active` is cleared: the turn's team still plays.
            let turn = self
                .w
                .turn
                .team
                .and_then(|t| self.w.teams.get(t.0 as usize))
                .map(|t| t.player);
            self.w
                .active
                .map(|a| a.player)
                .or(turn)
                .map_or(0, |p| p.0 as usize)
        }
        fn tick(&mut self, buttons: Buttons, command: Option<Command>) {
            let mut i = TickInput::empty(self.w.tick, 2);
            let me = self.me();
            i.players[me] = PlayerInput { buttons, command };
            self.w.step(&i, self.c);
            self.events.extend(self.w.events.drain());
        }
        fn idle(&mut self, n: u32) {
            for _ in 0..n {
                self.tick(Buttons::empty(), None);
            }
        }
        fn select(&mut self, id: &str) {
            let wid = self.c.weapons.id_of(id).expect(id);
            self.tick(
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: wid }),
            );
        }
        /// Face the enemy and aim level.
        fn face_enemy(&mut self) {
            let me = self.w.active.expect("active").worm;
            let x = self.w.worms.get(me).expect("me").pos.x;
            let toward = if x < Fx::from_int(500) {
                Buttons::RIGHT
            } else {
                Buttons::LEFT
            };
            self.tick(toward, None); // one tick turns without moving a whole pixel
            self.tick(Buttons::empty(), None);
            let aim = self.w.worms.get(me).expect("me").aim;
            // Level, or as low as the weapon goes (the uppercut aims 40°–88°, #500).
            let lowest = self
                .w
                .turn
                .weapon
                .and_then(|w| self.c.weapons.get(w))
                .map_or(Fx::ZERO, |w| match w.aim {
                    AimMode::Angular { min_deg, .. } => min_deg.max(Fx::ZERO),
                    _ => Fx::ZERO,
                });
            assert!((aim - lowest).abs() < Fx::ONE, "{aim:?}");
        }
        fn count(&self, f: fn(&SimEvent) -> bool) -> usize {
            self.events.iter().filter(|e| f(e)).count()
        }
    }

    /// Hang the active worm on a rope `len` px below an anchor straight above it.
    fn hang(p: &mut Pad, len: i32) -> WormId {
        let me = p.w.active.expect("active").worm;
        let w = p.w.worms.get_mut(me).expect("me");
        w.pos.y -= Fx::from_int(30);
        let anchor = w.pos - Vec2Fx::from_ints(0, len);
        w.motion.mode = MovementMode::Air;
        assert!(crate::worm::enter_tool(
            w,
            crate::worm::ToolUse::Rope {
                anchor: Some(anchor),
                max: Fx::from_int(300),
                climb: Fx::ONE,
            },
        ));
        me
    }

    #[test]
    fn a_weapon_fires_from_the_rope_and_the_shooter_keeps_hanging() {
        // #489: as in Worms, a rope is a firing platform; the turn's Settle doesn't drop it.
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("bazooka");
        let me = hang(&mut p, 60);
        for _ in 0..70 {
            p.tick(Buttons::FIRE, None); // a full charge, well clear of the shooter
        }
        p.idle(1);
        assert_eq!(
            p.count(|e| matches!(e, SimEvent::Fired { .. })),
            1,
            "fired from the rope"
        );
        for _ in 0..900 {
            if matches!(p.w.turn.phase, TurnPhase::Retreat { .. }) {
                break;
            }
            p.idle(1);
        }
        assert!(matches!(p.w.turn.phase, TurnPhase::Retreat { .. }));
        assert_eq!(
            p.w.worms.get(me).expect("me").motion.mode,
            MovementMode::Rope,
            "still hanging in Retreat"
        );
    }

    #[test]
    fn shift_aims_on_the_rope_and_plain_up_climbs() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("bazooka");
        let me = hang(&mut p, 60);
        let len = |p: &Pad| match &p.w.worms.get(me).expect("me").motion.tool {
            crate::worm::Tool::Rope { length, .. } => *length,
            _ => panic!("let go"),
        };
        let (aim0, len0) = (p.w.worms.get(me).expect("me").aim, len(&p));
        for _ in 0..10 {
            p.tick(Buttons::UP, None);
        }
        assert_eq!(p.w.worms.get(me).expect("me").aim, aim0, "↑ alone climbs");
        assert!(len(&p) < len0);
        let len1 = len(&p);
        for _ in 0..10 {
            p.tick(Buttons::UP | Buttons::FINE, None);
        }
        assert!(p.w.worms.get(me).expect("me").aim > aim0, "Shift + ↑ aims");
        assert_eq!(len(&p), len1, "and doesn't climb");
    }

    #[test]
    fn swinging_on_a_rope_knocks_another_worm_flying() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        let me = hang(&mut p, 60);
        let other = p.w.worms.iter().map(|(id, _)| id).find(|&id| id != me);
        let other = other.expect("other");
        let my = p.w.worms.get(me).expect("me").pos;
        p.w.worms.get_mut(me).expect("me").vel = Vec2Fx::from_ints(3, 0);
        p.w.worms.get_mut(other).expect("o").pos = my + Vec2Fx::from_ints(10, 0);
        p.idle(1);
        let o = p.w.worms.get(other).expect("o");
        assert_eq!(o.motion.mode, MovementMode::Air, "knocked off its feet");
        assert!(o.vel.x > Fx::ONE, "along the swing: {:?}", o.vel);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Bumped { .. })), 1);
        assert!(
            p.w.worms.get(me).expect("me").vel.length() < Fx::from_int(2),
            "the swinger slows"
        );
    }

    /// The duel's turn mole and the other, standing `gap` px to its right (#573).
    fn side_by_side(p: &mut Pad, gap: i32) -> (WormId, WormId) {
        p.idle(30);
        let me = p.w.active.expect("active").worm;
        let other = p.w.worms.iter().map(|(id, _)| id).find(|&id| id != me);
        let other = other.expect("other");
        let my = p.w.worms.get(me).expect("me").pos;
        let o = p.w.worms.get_mut(other).expect("o");
        o.pos = my + Vec2Fx::from_ints(gap, 0);
        p.idle(5);
        (me, other)
    }

    #[test]
    fn a_mole_cannot_walk_through_another() {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        let (me, other) = side_by_side(&mut p, 30);
        let o0 = p.w.worms.get(other).expect("o").pos;
        for _ in 0..180 {
            p.tick(Buttons::RIGHT, None);
        }
        let my = p.w.worms.get(me).expect("me").pos;
        let o = p.w.worms.get(other).expect("o").pos;
        assert_eq!(o, o0, "not shoved");
        let r2 = p.w.rules.movement.radius * 2;
        assert!(my.x < o.x, "never past it: {my:?} {o:?}");
        assert!(
            (o - my).length() >= r2 - Fx::ONE,
            "stopped against it: {my:?} {o:?}"
        );
        assert!(o.x - my.x <= r2 + Fx::from_int(2), "walked right up to it");
    }

    #[test]
    fn without_mole_collision_moles_walk_through_each_other() {
        let c = content();
        let mut w = duel(&c);
        w.rules.movement.collide = false;
        let mut p = pad(&mut w, &c);
        let (me, other) = side_by_side(&mut p, 30);
        for _ in 0..180 {
            p.tick(Buttons::RIGHT, None);
        }
        let my = p.w.worms.get(me).expect("me").pos;
        let o = p.w.worms.get(other).expect("o").pos;
        assert!(my.x > o.x, "walked through: {my:?} {o:?}");
    }

    #[test]
    fn a_mole_dropped_on_another_slides_off_its_head_and_lands() {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        let (me, other) = side_by_side(&mut p, 0);
        // Lift it straight above the other.
        let o = p.w.worms.get(other).expect("o").pos;
        let w = p.w.worms.get_mut(me).expect("me");
        w.pos = o - Vec2Fx::from_ints(0, 40);
        w.motion.mode = MovementMode::Air;
        w.motion.peak_y = w.pos.y;
        p.idle(240);
        let a = p.w.worms.get(me).expect("me");
        let b = p.w.worms.get(other).expect("o");
        assert_eq!(a.motion.mode, MovementMode::Walk, "landed: {:?}", a.pos);
        assert_eq!(b.motion.mode, MovementMode::Walk);
        let r2 = p.w.rules.movement.radius * 2;
        assert!(
            (b.pos - a.pos).length() >= r2 - Fx::ONE,
            "side by side: {:?} {:?}",
            a.pos,
            b.pos
        );
        assert!((a.pos.y - b.pos.y).abs() < Fx::ONE, "both on the ground");
    }

    #[test]
    fn a_mole_thrown_into_another_knocks_it() {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        let (me, other) = side_by_side(&mut p, 14);
        let w = p.w.worms.get_mut(me).expect("me");
        w.pos.y -= Fx::from_int(2);
        w.motion.mode = MovementMode::Air;
        w.vel = Vec2Fx::from_ints(4, 0);
        p.events.clear();
        p.idle(2);
        let o = p.w.worms.get(other).expect("o");
        assert_eq!(o.motion.mode, MovementMode::Air, "knocked off its feet");
        assert!(o.vel.x > Fx::ONE, "along the throw: {:?}", o.vel);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Bumped { .. })), 1);
        assert!(
            p.w.worms.get(me).expect("me").vel.x < Fx::from_int(4),
            "the thrown one slows"
        );
    }

    fn pad<'a>(w: &'a mut World, c: &'a Content) -> Pad<'a> {
        Pad {
            w,
            c,
            events: Vec::new(),
        }
    }

    #[test]
    fn jump_while_charging_takes_the_shot_back_at_no_cost() {
        // #491: a charge you don't like can be dropped instead of fired.
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        p.select("grenade");
        for _ in 0..20 {
            p.tick(Buttons::FIRE, None);
        }
        assert_eq!(p.w.turn.phase, TurnPhase::Charge);
        p.tick(Buttons::FIRE | Buttons::JUMP, None);
        assert_eq!(p.w.turn.phase, TurnPhase::Charge, "one tick isn't a cancel");
        p.tick(Buttons::FIRE | Buttons::JUMP, None);
        assert_eq!(p.w.turn.phase, TurnPhase::Aim, "back to aiming");
        assert_eq!(p.w.turn.charge_held, 0);
        assert_eq!(
            p.count(|e| matches!(e, SimEvent::ChargeCancelled { .. })),
            1
        );
        // Letting go of FIRE afterwards fires nothing; a new press charges again.
        p.idle(5);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 0);
        let me = p.w.active.expect("active").worm;
        assert_eq!(
            p.w.worms.get(me).expect("me").motion.mode,
            MovementMode::Walk,
            "and didn't jump"
        );
        for _ in 0..10 {
            p.tick(Buttons::FIRE, None);
        }
        p.idle(1);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
    }

    #[test]
    fn letting_go_of_fire_into_a_jump_still_fires() {
        // The retreat move: release FIRE and jump away. Merged by lockstep into one tick of
        // FIRE + JUMP, it must not read as a cancel.
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        p.select("bazooka");
        for _ in 0..20 {
            p.tick(Buttons::FIRE, None);
        }
        p.tick(Buttons::FIRE | Buttons::JUMP, None);
        p.tick(Buttons::JUMP, None);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
        assert_eq!(
            p.count(|e| matches!(e, SimEvent::ChargeCancelled { .. })),
            0
        );
    }

    #[test]
    fn the_fuse_setting_is_kept_across_weapons_and_ignored_where_fixed() {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        let team = p.w.turn.team.expect("team");
        p.select("grenade");
        p.tick(Buttons::empty(), Some(Command::SetFuse { seconds: 1 }));
        assert_eq!(p.w.teams[team.0 as usize].fuse_seconds, 1);
        assert_eq!(p.count(|e| matches!(e, SimEvent::SettingChanged { .. })), 1);
        p.select("bazooka");
        p.select("cluster_bomb");
        assert_eq!(p.w.turn.fuse_seconds, 1, "kept across weapons");
        // A fixed fuse ignores it.
        let fixed = c
            .weapons
            .get(c.weapons.id_of("dynamite").expect("dyn"))
            .expect("w");
        assert!(fixed.fuse.as_ref().is_some_and(|f| !f.adjustable));
        assert_eq!(chosen_fuse(fixed, 1), None);
        // The next turn of this team starts on it.
        p.w.turn.fuse_seconds = 0;
        p.w.deploy_for_test(team);
        assert_eq!(p.w.turn.fuse_seconds, 1);
    }

    #[test]
    fn a_locked_homing_missile_cruises_then_falls_if_it_misses() {
        // #500: half a second ballistic, then 2.5 s powered at 5 px/tick towards the target
        // (no gravity), then ballistic again.
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        let hm = c.weapons.id_of("homing_missile").expect("homing");
        let id = p.w.spawn_projectile(
            &c,
            hm,
            Vec2Fx::from_ints(500, 100),
            Vec2Fx::from_ints(3, 0),
            None,
            None,
        );
        // A target far off the map's top, so it never arrives.
        p.w.projectiles.get_mut(id).expect("p").target = Some(Vec2Fx::from_ints(500, -4000));
        p.idle(31);
        assert_eq!(p.count(|e| matches!(e, SimEvent::HomingLocked { .. })), 1);
        p.idle(60);
        let q = p.w.projectiles.get(id).expect("flying");
        assert!(
            (q.vel.length() - Fx::from_int(5)).abs() < Fx::HALF,
            "{:?}",
            q.vel
        );
        assert!(
            q.vel.y < -Fx::from_int(4),
            "climbing at it, gravity off: {:?}",
            q.vel
        );
        p.idle(100);
        let v0 = p.w.projectiles.get(id).expect("flying").vel.y;
        p.idle(10);
        let v1 = p.w.projectiles.get(id).expect("flying").vel.y;
        assert!(
            v1 > v0 + Fx::HALF,
            "falling again after the lock: {v0:?} → {v1:?}"
        );
    }

    #[test]
    fn cluster_bomblets_fan_out_evenly_every_time() {
        // #500: no jitter, so the fan is symmetric and the same every throw.
        let c = content();
        let fan = || {
            let mut w = duel(&c);
            let cb = c.weapons.id_of("cluster_bomb").expect("cluster");
            let ctx = crate::effects::EffectCtx {
                weapon: cb,
                owner: None,
                dir: Vec2Fx::ZERO,
                immune: None,
            };
            let spec = tt_content::weapon::ClusterSpec {
                spawn: "cluster_fragment".into(),
                count: 5,
                speed: Fx::from_int(4),
                spread_deg: Fx::from_int(55),
            };
            crate::effects::cluster(&mut w, &c, &ctx, Vec2Fx::from_ints(500, 200), &spec);
            let v: Vec<Vec2Fx> = w.projectiles.iter().map(|(_, q)| q.vel).collect();
            v
        };
        let (a, b) = (fan(), fan());
        assert_eq!(a.len(), 5);
        assert_eq!(a, b, "the same every time");
        let tiny = Fx::from_ratio(1, 10_000); // the sine table's rounding
        for (l, r) in a.iter().zip(a.iter().rev()) {
            assert!(
                (l.y - r.y).abs() < tiny && (l.x + r.x).abs() < tiny,
                "symmetric"
            );
        }
    }

    /// Swing the bat at `deg` at a mole standing right beside the shooter: the target's
    /// launch velocity.
    fn bat_at(deg: i32) -> Vec2Fx {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        p.select("baseball_bat");
        p.face_enemy();
        let me = p.w.active.expect("active").worm;
        let other = p.w.worms.iter().map(|(id, _)| id).find(|&id| id != me);
        let other = other.expect("other");
        let (pos, side) = {
            let m = p.w.worms.get(me).expect("me");
            (m.pos, m.motion.facing.sign())
        };
        p.w.worms.get_mut(other).expect("o").pos = pos + Vec2Fx::from_ints(9 * side, 0);
        p.tick(
            Buttons::empty(),
            Some(Command::SetAim {
                angle: tt_proto::AimAngle((deg * 100) as i16),
            }),
        );
        p.tick(Buttons::FIRE, None);
        p.idle(1);
        let v = p.w.worms.get(other).expect("o").vel;
        Vec2Fx::new(v.x * side, v.y)
    }

    #[test]
    fn the_bat_sends_its_target_along_the_aim() {
        // #500: a high swing still hits a mole beside you, and throws it steeply; a level one
        // sends it out flat.
        let (flat, high) = (bat_at(0), bat_at(60));
        assert!(flat.x > Fx::ZERO && high.x > Fx::ZERO, "{flat:?} {high:?}");
        assert!(-flat.y < flat.x / 3, "flat: {flat:?}");
        assert!(-high.y > high.x, "steep: {high:?}");
    }

    #[test]
    fn r_turns_a_girder_and_it_is_placed_at_that_angle() {
        // #498: two presses of R tilt the girder 45° up to the right.
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        p.select("girder");
        let team = p.w.turn.team.expect("team");
        for _ in 0..2 {
            p.tick(Buttons::empty(), Some(Command::CycleVariant));
            p.idle(1);
        }
        assert_eq!(p.w.teams[team.0 as usize].girder_step, 2);
        let at = tt_proto::IVec2::new(500, 150);
        p.tick(Buttons::empty(), Some(Command::Target { at }));
        p.idle(2);
        let solid = |dx: i32, dy: i32| p.w.terrain.is_solid(at.x + dx, at.y + dy);
        assert!(
            solid(0, 0) && solid(20, -20) && solid(-20, 20),
            "along 45° up-right"
        );
        assert!(!solid(28, 0) && !solid(-28, 0), "not level");
        assert!(!solid(20, 20), "not the other diagonal");
        // The angle is kept for the team's next girder; eight steps come round to level.
        assert_eq!(p.w.teams[team.0 as usize].girder_step, 2);
        assert_eq!(girder_dir(GIRDER_STEPS), girder_dir(0));
        assert_eq!(girder_dir(0), Vec2Fx::new(Fx::ONE, Fx::ZERO));
    }

    /// Throw a grenade at full power on `low` bounce: how far it rolled on from its first
    /// bounce until it went off.
    fn roll_after_first_bounce(low: bool) -> Fx {
        let c = content();
        let mut w = duel(&c);
        let mut p = pad(&mut w, &c);
        p.idle(30);
        p.select("grenade");
        p.face_enemy();
        let team = p.w.turn.team.expect("team");
        if low {
            p.tick(Buttons::empty(), Some(Command::CycleVariant));
            assert!(p.w.teams[team.0 as usize].low_bounce, "R set low bounce");
        }
        for _ in 0..12 {
            p.tick(Buttons::UP, None); // lob it
        }
        for _ in 0..25 {
            p.tick(Buttons::FIRE, None);
        }
        let mut first = None;
        let mut last = Fx::ZERO;
        for _ in 0..400 {
            p.tick(Buttons::empty(), None);
            let Some((_, g)) = p.w.projectiles.iter().next() else {
                break;
            };
            assert_eq!(g.low_bounce, low);
            if first.is_none() && g.bounces > 0 {
                first = Some(g.pos.x);
            }
            last = g.pos.x;
        }
        (last - first.expect("bounced")).abs()
    }

    #[test]
    fn low_bounce_keeps_a_grenade_near_where_it_lands() {
        let (low, high) = (
            roll_after_first_bounce(true),
            roll_after_first_bounce(false),
        );
        assert!(low * 2 < high, "low {low:?} vs high {high:?}");
    }

    /// Fire walking bomb `weapon` at the enemy 200 px away: the pad, after one tick.
    fn walking_bomb<'a>(w: &'a mut World, c: &'a Content, weapon: &str) -> Pad<'a> {
        let mut p = Pad {
            w,
            c,
            events: Vec::new(),
        };
        p.idle(30);
        unlock(p.w, c, weapon);
        p.select(weapon);
        p.face_enemy();
        p.tick(Buttons::FIRE, None);
        p.tick(Buttons::empty(), None);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
        p
    }

    fn the_bomb(p: &Pad) -> Option<crate::entities::Projectile> {
        p.w.projectiles.iter().map(|(_, q)| q.clone()).next()
    }

    #[test]
    fn a_mole_bomb_walks_to_the_enemy_and_goes_off_on_touch() {
        // #490: it lands, marches along the flat towards the enemy and blows up on contact.
        let c = content();
        let mut w = duel(&c);
        let mut p = walking_bomb(&mut w, &c, "mole_bomb");
        let me = p.w.turn.worm.expect("turn worm");
        let enemy = p.w.worms.iter().map(|(id, _)| id).find(|&id| id != me);
        let enemy = enemy.expect("enemy");
        let start = the_bomb(&p).expect("out").pos.x;
        let mut walked = false;
        for _ in 0..400 {
            let Some(b) = the_bomb(&p) else { break };
            walked |= b.walker.is_some_and(|w| w.grounded);
            p.idle(1);
        }
        assert!(walked, "it walked");
        assert!(the_bomb(&p).is_none(), "and went off before its fuse");
        assert!(
            p.w.worms.get(enemy).expect("e").health < Fx::from_int(100),
            "next to the enemy"
        );
        assert_eq!(
            p.w.worms.get(me).expect("me").health,
            Fx::from_int(100),
            "far from its owner ({start:?})"
        );
    }

    #[test]
    fn a_mole_bomb_climbs_steps_and_turns_back_at_a_wall() {
        let c = content();
        let mut w = duel(&c);
        // In front of each worm, a 3 px step and then a tall wall (mirrored about x = 500,
        // whichever worm shoots first).
        for d in 40..100 {
            for y in 297..300 {
                w.terrain.set(400 + d, y, tt_terrain::materials::SOIL);
                w.terrain.set(600 - d, y, tt_terrain::materials::SOIL);
            }
        }
        for d in 70..80 {
            for y in 200..300 {
                w.terrain.set(400 + d, y, tt_terrain::materials::ROCK);
                w.terrain.set(600 - d, y, tt_terrain::materials::ROCK);
            }
        }
        w.terrain.finish_tick();
        let mut p = walking_bomb(&mut w, &c, "mole_bomb");
        let me = p.w.turn.worm.expect("turn worm");
        let home = p.w.worms.get(me).expect("me").pos.x;
        let dir0 = if home < Fx::from_int(500) { 1 } else { -1 };
        let out = |x: Fx| (x - home) * dir0; // distance out from the shooter
        let mut furthest = Fx::ZERO;
        let mut turned = false;
        let mut on_step = false;
        for _ in 0..400 {
            let Some(b) = the_bomb(&p) else { break };
            furthest = furthest.max(out(b.pos.x));
            on_step |= b.pos.y < Fx::from_int(296) && out(b.pos.x) > Fx::from_int(45);
            turned |= b.walker.is_some_and(|w| w.dir as i32 != dir0);
            p.idle(1);
        }
        assert!(on_step, "climbed the step");
        assert!(
            furthest < Fx::from_int(70),
            "never through the wall: {furthest:?}"
        );
        assert!(turned, "turned back");
    }

    #[test]
    fn fire_sets_a_mole_bomb_off_early() {
        let c = content();
        let mut w = duel(&c);
        let mut p = walking_bomb(&mut w, &c, "mole_bomb");
        p.idle(60);
        assert!(the_bomb(&p).is_some());
        p.tick(Buttons::FIRE, None);
        assert!(the_bomb(&p).is_none(), "gone off on the press");
        assert_eq!(p.count(|e| matches!(e, SimEvent::Explosion { .. })), 1);
    }

    #[test]
    fn a_super_mole_flies_where_it_is_steered_and_drops_on_fire() {
        let c = content();
        let mut w = duel(&c);
        let mut p = walking_bomb(&mut w, &c, "super_mole");
        p.idle(30);
        p.tick(Buttons::FIRE, None); // take off
        p.idle(1);
        let b = the_bomb(&p).expect("flying");
        assert!(b.walker.is_some_and(|w| w.flight.is_some()), "in flight");
        let y0 = b.pos.y;
        p.idle(20);
        let b = the_bomb(&p).expect("flying");
        assert!(b.pos.y < y0 - Fx::from_int(20), "climbs, no gravity");
        // Hold ← or → (whichever turns it): its heading turns.
        let h0 = b.vel;
        for _ in 0..20 {
            p.tick(Buttons::RIGHT, None);
        }
        let h1 = the_bomb(&p).expect("flying").vel;
        let turn = h0.x * h1.y - h0.y * h1.x;
        assert!(turn > Fx::ZERO, "→ turns it clockwise: {h0:?} → {h1:?}");
        p.tick(Buttons::FIRE, None);
        assert!(the_bomb(&p).is_none(), "Fire again sets it off");
    }

    /// Unlock `weapon` for both teams: ammo, and enough rounds played for its delay.
    fn unlock(w: &mut World, c: &Content, weapon: &str) {
        let wid = c.weapons.id_of(weapon).expect(weapon);
        for t in w.teams.iter_mut() {
            if t.ammo.len() < c.weapons.len() {
                t.ammo = c
                    .weapons
                    .iter()
                    .map(|(_, d)| match d.ammo {
                        Ammo::Infinite => None,
                        Ammo::Limited(n) => Some(n),
                    })
                    .collect();
            }
            t.ammo[wid.0 as usize] = Some(5);
        }
        w.turn.turn_number += 20;
    }

    /// A duel with `weapon` selected and the enemy `gap` px in front of the shooter's centre
    /// (they overlap below 10 px: worms don't collide), handed to `then` with the enemy's id.
    fn facing_enemy<R>(
        c: &Content,
        weapon: &str,
        gap: i32,
        then: impl FnOnce(&mut Pad, WormId) -> R,
    ) -> R {
        let mut w = duel(c);
        let mut p = Pad {
            w: &mut w,
            c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select(weapon);
        p.face_enemy();
        let me = p.w.active.expect("active").worm;
        let other = p.w.worms.iter().map(|(id, _)| id).find(|&id| id != me);
        let other = other.expect("other");
        // In front of the shooter, whichever way `face_enemy` turned it.
        let my = p.w.worms.get(me).expect("me").pos;
        let dir = if my.x < Fx::from_int(500) { 1 } else { -1 };
        p.w.worms.get_mut(other).expect("o").pos = my + Vec2Fx::from_ints(dir * gap, 0);
        then(&mut p, other)
    }

    /// Fire `weapon` once at an enemy `gap` px in front: the enemy's damage.
    fn point_blank(c: &Content, weapon: &str, gap: i32) -> Fx {
        facing_enemy(c, weapon, gap, |p, other| {
            let before = p.w.worms.get(other).expect("o").health;
            p.tick(Buttons::FIRE, None);
            p.tick(Buttons::empty(), None);
            assert!(
                p.count(|e| matches!(e, SimEvent::Fired { .. })) >= 1,
                "{weapon} fired"
            );
            before - p.w.worms.get(other).expect("o").health
        })
    }

    /// Fire `weapon` once, level, at a full-health enemy `gap` px away, until the burst ends
    /// (#453): (damage, its fastest speed meanwhile, px/tick).
    fn burst(c: &Content, weapon: &str, gap: i32) -> (Fx, Fx) {
        facing_enemy(c, weapon, gap, |p, other| {
            let before = p.w.worms.get(other).expect("o").health;
            p.tick(Buttons::FIRE, None);
            let mut fastest = p.w.worms.get(other).expect("o").vel.length();
            for _ in 0..120 {
                if p.w.turn.burst.is_none() {
                    break;
                }
                p.tick(Buttons::empty(), None);
                fastest = fastest.max(p.w.worms.get(other).expect("o").vel.length());
            }
            assert!(p.w.turn.burst.is_none(), "{weapon}: the burst ends");
            (before - p.w.worms.get(other).expect("o").health, fastest)
        })
    }

    /// Where a strike's stick lands on average with wind `wind` (−1..1), px.
    fn strike_lands(c: &Content, weapon: &str, wind: Fx, target_x: i32) -> i64 {
        let mut w = duel(c);
        let mut p = Pad {
            w: &mut w,
            c,
            events: Vec::new(),
        };
        p.idle(30);
        p.w.wind.current = wind;
        p.w.wind.target = wind;
        p.w.turn.turn_number = 40;
        p.select(weapon);
        let gy = (0..p.w.terrain.height() as i32)
            .find(|&y| p.w.terrain.solid_at(target_x, y))
            .expect("ground");
        p.tick(
            Buttons::empty(),
            Some(Command::Target {
                at: IVec2::new(target_x, gy - 2),
            }),
        );
        let mut last: std::collections::BTreeMap<u32, Fx> = Default::default();
        let mut landed: std::collections::BTreeMap<u32, Fx> = Default::default();
        for _ in 0..600 {
            p.tick(Buttons::empty(), None);
            let now: std::collections::BTreeMap<u32, Fx> =
                p.w.projectiles
                    .iter()
                    .map(|(id, pr)| (id.0.index, pr.pos.x))
                    .collect();
            for (k, x) in &last {
                if !now.contains_key(k) {
                    landed.entry(*k).or_insert(*x);
                }
            }
            last = now;
        }
        let xs: Vec<i64> = landed.values().map(|x| x.floor_int()).collect();
        xs.iter().sum::<i64>() / xs.len().max(1) as i64
    }

    #[test]
    fn strikes_drift_with_the_wind_by_their_weight() {
        // #662: bombs barely move in a full wind; letters a little more; a bazooka's shell
        // is the yardstick for "wind-affected".
        let c = content();
        for (weapon, most) in [
            ("air_strike", 60),
            ("carpet_bomb", 40),
            ("napalm_strike", 70),
            ("mine_strike", 60),
            ("brick_strike", 140),
        ] {
            let calm = strike_lands(&c, weapon, Fx::ZERO, 600);
            let windy = strike_lands(&c, weapon, Fx::ONE, 600);
            std::println!("{weapon}: drifts {} px in a full wind", windy - calm);
            assert!(windy >= calm, "{weapon}: drifts downwind");
            assert!(windy - calm <= most, "{weapon}: drifts {} px", windy - calm);
        }
    }

    #[test]
    fn a_mole_squadron_drops_bombs_that_walk() {
        // #524: an air strike whose bodies are walking bombs.
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.w.turn.turn_number = 40;
        p.select("mole_squadron");
        // Clear of both moles (400 and 600), so none goes off on landing.
        let x = 860;
        let gy = (0..p.w.terrain.height() as i32)
            .find(|&y| p.w.terrain.solid_at(x, y))
            .expect("ground");
        p.tick(
            Buttons::empty(),
            Some(Command::Target {
                at: tt_proto::IVec2::new(x, gy - 4),
            }),
        );
        let mut walkers = 0;
        for _ in 0..900 {
            p.idle(1);
            walkers = walkers.max(
                p.w.projectiles
                    .iter()
                    .filter(|(_, b)| b.walker.is_some_and(|k| k.grounded))
                    .count(),
            );
        }
        assert!(walkers >= 2, "its bombs land and walk ({walkers})");
    }

    #[test]
    fn a_plane_delivers_the_strike_across_the_target() {
        // #662: the bodies leave a passing plane one by one, carrying its speed, and land
        // spaced across the target; the plane holds Flight until its last drop.
        let c = content();
        for weapon in ["air_strike", "carpet_bomb", "napalm_strike", "mine_strike"] {
            let mut w = duel(&c);
            let mut p = Pad {
                w: &mut w,
                c: &c,
                events: Vec::new(),
            };
            p.idle(30);
            p.w.wind.current = Fx::ZERO;
            p.w.wind.target = Fx::ZERO;
            // Past every strike's opening delay.
            p.w.turn.turn_number = 40;
            p.select(weapon);
            let me = p.w.active.expect("active").worm;
            let target_x = 700;
            // The ground under the target.
            let gy = (0..p.w.terrain.height() as i32)
                .find(|&y| p.w.terrain.solid_at(target_x, y))
                .expect("ground");
            p.tick(
                Buttons::empty(),
                Some(Command::Target {
                    at: IVec2::new(target_x, gy - 2),
                }),
            );
            let pass = p
                .events
                .iter()
                .find_map(|e| match e {
                    SimEvent::PlanePass { from, vel, .. } => Some((*from, *vel)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{weapon}: a plane"));
            assert!(pass.0.y < Fx::ZERO, "{weapon}: it flies above the map");
            assert!(p.w.turn.strike.is_some());
            assert!(
                p.w.projectiles.is_empty(),
                "{weapon}: nothing drops at once"
            );
            let count = match &c
                .weapons
                .get(c.weapons.id_of(weapon).expect("w"))
                .expect("w")
                .launch
            {
                tt_content::weapon::LaunchKind::AirStrike(a) => a.count as usize,
                _ => unreachable!(),
            };
            // Where each ends: its last place before it's gone (a blast, a fire, a mine).
            let mut last: std::collections::BTreeMap<u32, Fx> = Default::default();
            let mut landed: std::collections::BTreeMap<u32, Fx> = Default::default();
            for _ in 0..600 {
                p.tick(Buttons::empty(), None);
                assert!(
                    p.w.turn.strike.is_none() || p.w.turn.phase == TurnPhase::Flight,
                    "{weapon}: the plane holds Flight"
                );
                let now: std::collections::BTreeMap<u32, Fx> =
                    p.w.projectiles
                        .iter()
                        .map(|(id, pr)| (id.0.index, pr.pos.x))
                        .collect();
                for (k, x) in &last {
                    if !now.contains_key(k) {
                        landed.entry(*k).or_insert(*x);
                    }
                }
                last = now;
                p.events.clear();
            }
            assert!(p.w.turn.strike.is_none(), "{weapon}: every body dropped");
            assert!(landed.len() >= count.min(3), "{weapon}: {landed:?}");
            let xs: Vec<i64> = landed.values().map(|x| x.floor_int()).collect();
            let mean = xs.iter().sum::<i64>() / xs.len() as i64;
            assert!(
                (mean - i64::from(target_x)).abs() < 40,
                "{weapon}: the stick lands round {mean}, not the target {target_x}: {xs:?}"
            );
            let _ = me;
        }
    }

    #[test]
    fn a_burst_fires_one_round_per_interval_and_holds_flight() {
        // #453: the minigun's 20 rounds come one every 2 ticks, each its own `Fired`.
        let c = content();
        facing_enemy(&c, "minigun", 200, |p, _| {
            p.tick(Buttons::FIRE, None);
            assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
            for t in 0..38 {
                assert_eq!(
                    p.w.turn.phase,
                    TurnPhase::Flight,
                    "tick {t}: held in Flight"
                );
                p.tick(Buttons::empty(), None);
            }
            assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 20);
            assert!(p.w.turn.burst.is_none());
        });
    }

    #[test]
    fn bullet_bursts_hurt_but_do_not_one_shot() {
        // #176: a minigun burst killed a 100 HP worm at 40 px, and the smg took 50; the
        // stacked knockback hit the 12 px/tick speed cap.
        let c = content();
        let cap = 12;
        for (weapon, close_max) in [("minigun", 55), ("smg", 35), ("shotgun", 25)] {
            let row: std::vec::Vec<(i32, i64, i64)> = [40, 100, 200, 400]
                .into_iter()
                .map(|gap| {
                    let (dmg, speed) = burst(&c, weapon, gap);
                    (gap, dmg.floor_int(), (speed * 10).floor_int())
                })
                .collect();
            std::println!("{weapon} (gap, hp, speed×10): {row:?}");
            for &(gap, dmg, speed) in &row {
                assert!(dmg <= close_max, "{weapon} at {gap} px: {dmg} HP");
                assert!(
                    speed < cap * 10,
                    "{weapon} at {gap} px flings at {speed}/10"
                );
            }
            assert!(row[0].1 >= 20, "{weapon} still hurts up close: {row:?}");
        }
    }

    #[test]
    fn hitscan_and_melee_hit_a_worm_overlapping_the_shooter() {
        // #177: the ray started at the muzzle, 9 px out, so a target whose disk lay behind it
        // took nothing from the shotgun.
        let c = content();
        for weapon in ["shotgun", "handgun", "uppercut", "baseball_bat"] {
            for gap in [0, 2, 3, 6, 9] {
                let dmg = point_blank(&c, weapon, gap);
                assert!(dmg > Fx::ZERO, "{weapon} at {gap} px: no damage");
            }
        }
    }

    #[test]
    fn bazooka_charge_fire_flight_and_retreat() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("bazooka");
        p.face_enemy();
        // Aim up a bit, charge ~half, release.
        for _ in 0..20 {
            p.tick(Buttons::UP, None);
        }
        let shooter = p.w.active.expect("active").worm;
        // Aim speeds up as it's held (#481): 20 ticks sweep about 16°.
        let swept = (1..=20).fold(Fx::ZERO, |a, h| a + aim_step(h));
        assert_eq!(p.w.worms.get(shooter).expect("s").aim, swept);
        assert!(swept > Fx::from_int(16) && swept < Fx::from_int(17));
        assert_eq!(aim_step(1), Fx::HALF, "a tap nudges half a degree");
        assert_eq!(
            aim_step(31),
            Fx::from_ratio(3, 2),
            "a long hold sweeps 1.5°/tick"
        );
        assert_eq!(aim_step(500), Fx::from_ratio(3, 2));
        for _ in 0..30 {
            p.tick(Buttons::FIRE, None);
        }
        assert_eq!(p.w.turn.phase, TurnPhase::Charge);
        p.tick(Buttons::empty(), None);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
        assert!(matches!(
            p.w.turn.phase,
            TurnPhase::Flight | TurnPhase::Settle { .. }
        ));
        assert_eq!(p.w.active, None, "no control during flight");
        p.idle(400);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Explosion { .. })), 1);
        // Retreat came and went; it is now the other team's turn.
        assert_ne!(p.w.active.map(|a| a.worm), Some(shooter));
    }

    #[test]
    fn a_loaded_mod_flies_the_next_shot_as_its_copy_once() {
        // #693: a crafted mod swaps the weapon's `~<weapon>/+<mod>` copy into the next
        // projectile shot, then it's spent.
        let c = content().for_preset("intermediate").expect("scheme");
        let heavy = c.weapons.id_of("~bazooka/+heavy").expect("mod copy");
        let copy = c.weapons.get(heavy).expect("copy");
        let tt_content::weapon::LaunchKind::Projectile(spec) = &copy.launch else {
            panic!("a projectile");
        };
        assert_eq!(spec.wind_factor, Fx::ZERO, "heavy rounds ignore the wind");
        assert!(
            copy.tags.contains(&tt_content::weapon::Tag::Fragment),
            "hidden"
        );
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        let team = p.w.turn.team.expect("team");
        p.w.teams[team.0 as usize].weapon_mod = Some(tt_content::craft::WeaponMod::Heavy);
        p.select("bazooka");
        for _ in 0..61 {
            p.tick(Buttons::FIRE, None);
        }
        let (_, proj) = p.w.projectiles.iter().next().expect("in flight");
        assert_eq!(proj.weapon, heavy, "flies as the copy");
        assert_eq!(p.w.teams[team.0 as usize].weapon_mod, None, "spent");
        // Fired still names the weapon the player chose.
        let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
        assert!(p
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Fired { weapon, .. } if *weapon == bazooka)));
        // A weapon that takes no mod leaves it loaded.
        p.w.teams[team.0 as usize].weapon_mod = Some(tt_content::craft::WeaponMod::Cluster);
        let shotgun = c.weapons.id_of("shotgun").expect("shotgun");
        assert_eq!(p.w.modded(team, shotgun), shotgun);
        assert_ne!(p.w.modded(team, bazooka), bazooka);
    }

    #[test]
    fn full_charge_fires_by_itself() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("bazooka");
        for _ in 0..61 {
            p.tick(Buttons::FIRE, None);
        }
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 1);
    }

    #[test]
    fn grenade_uses_the_selected_fuse() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("grenade");
        p.tick(Buttons::empty(), Some(Command::SetFuse { seconds: 1 }));
        p.tick(Buttons::FIRE, None);
        p.tick(Buttons::empty(), None);
        let (_, proj) = p.w.projectiles.iter().next().expect("grenade in flight");
        assert!(proj.fuse_ticks.expect("fuse") <= 60);
        p.idle(70);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Explosion { .. })), 1);
    }

    #[test]
    fn shotgun_fires_twice_then_ends_the_turn() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("shotgun");
        p.face_enemy();
        let shooter = p.w.active.expect("active").worm;
        let enemy =
            p.w.worms
                .iter()
                .map(|(id, _)| id)
                .find(|&id| id != shooter)
                .expect("enemy");
        p.tick(Buttons::FIRE, None);
        // The hit knocks the enemy back; wait for the world to settle.
        for _ in 0..200 {
            if p.w.turn.phase == TurnPhase::Aim {
                break;
            }
            p.idle(1);
        }
        assert_eq!(p.w.turn.phase, TurnPhase::Aim, "second shot available");
        assert_eq!(p.w.active.map(|a| a.worm), Some(shooter));
        p.tick(Buttons::FIRE, None);
        p.idle(5);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 2);
        let hp = p.w.worms.get(enemy).expect("enemy").health;
        assert_eq!(hp, Fx::from_int(50), "two 25-HP hits at range");
        assert!(matches!(
            p.w.turn.phase,
            TurnPhase::Retreat { .. } | TurnPhase::Settle { .. }
        ));
    }

    #[test]
    fn hitscan_stops_at_terrain() {
        let c = content();
        let mut w = duel(&c);
        // Wall between the worms.
        for x in 495..505 {
            for y in 200..300 {
                w.terrain.set(x, y, m::ROCK);
            }
        }
        w.terrain.finish_tick();
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("shotgun");
        p.face_enemy();
        p.tick(Buttons::FIRE, None);
        p.idle(5);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Damaged { .. })), 0);
        assert_eq!(
            p.count(|e| matches!(e, SimEvent::Explosion { .. })),
            1,
            "hit the wall"
        );
    }

    #[test]
    fn rays_say_where_they_went_and_what_stopped_them() {
        // #511: each hitscan ray is a `Ray` from the muzzle to what stopped it.
        let c = content();
        let rock = || {
            let mut w = duel(&c);
            for x in 495..505 {
                for y in 200..300 {
                    w.terrain.set(x, y, m::ROCK);
                }
            }
            w.terrain.finish_tick();
            w
        };
        for (mut w, want_rock) in [(duel(&c), false), (rock(), true)] {
            let mut p = Pad {
                w: &mut w,
                c: &c,
                events: Vec::new(),
            };
            p.idle(30);
            p.select("shotgun");
            p.face_enemy();
            p.tick(Buttons::FIRE, None);
            p.idle(5);
            let rays: Vec<_> = p
                .events
                .iter()
                .filter_map(|e| match e {
                    SimEvent::Ray { from, to, end, .. } => Some((*from, *to, *end)),
                    _ => None,
                })
                .collect();
            assert_eq!(rays.len(), 1, "one ray for one shotgun round");
            let (from, to, end) = rays[0];
            let who = p
                .events
                .iter()
                .find_map(|e| match e {
                    SimEvent::Fired { worm, .. } => Some(*worm),
                    _ => None,
                })
                .expect("fired");
            let shooter = p.w.worms.get(who).unwrap().pos;
            let target = if shooter.x < Fx::from_int(500) {
                600
            } else {
                400
            };
            assert!(
                (from - shooter).length() > Fx::from_int(5),
                "from the muzzle"
            );
            if want_rock {
                assert_eq!(end, RayEnd::Terrain(m::ROCK));
                let gap = (to.x - Fx::from_int(500)).abs();
                assert!(gap <= Fx::from_int(6), "{to:?} stops at the wall");
            } else {
                assert!(matches!(end, RayEnd::Worm(_)), "{end:?}");
                let gap = (to.x - Fx::from_int(target)).abs();
                assert!(gap <= Fx::from_int(6), "{to:?} ends on the target");
            }
        }
    }

    #[test]
    fn cannot_fire_without_a_weapon_or_out_of_turn() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.tick(Buttons::FIRE, None);
        p.idle(2);
        assert_eq!(p.count(|e| matches!(e, SimEvent::Fired { .. })), 0);
        // The other player's FIRE is ignored.
        let other = 1 - p.me();
        let bz = c.weapons.id_of("bazooka").expect("bz");
        let mut i = TickInput::empty(p.w.tick, 2);
        i.players[other] = PlayerInput {
            buttons: Buttons::FIRE,
            command: Some(Command::SelectWeapon { weapon: bz }),
        };
        p.w.step(&i, &c);
        assert_eq!(p.w.turn.weapon, None);
    }

    #[test]
    fn aim_is_clamped_and_set_aim_works() {
        let c = content();
        let mut w = duel(&c);
        let mut p = Pad {
            w: &mut w,
            c: &c,
            events: Vec::new(),
        };
        p.idle(30);
        p.select("bazooka");
        for _ in 0..200 {
            p.tick(Buttons::UP, None);
        }
        let me = p.w.active.expect("a").worm;
        assert_eq!(p.w.worms.get(me).expect("m").aim, Fx::from_int(90));
        p.tick(
            Buttons::empty(),
            Some(Command::SetAim {
                angle: tt_proto::AimAngle(-4550),
            }),
        );
        assert_eq!(
            p.w.worms.get(me).expect("m").aim,
            Fx::from_ratio(-4550, 100)
        );
        p.tick(Buttons::DOWN | Buttons::FINE, None);
        assert_eq!(
            p.w.worms.get(me).expect("m").aim,
            Fx::from_ratio(-4550, 100) - Fx::from_ratio(1, 4)
        );
    }
}
