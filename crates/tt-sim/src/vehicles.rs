//! Vehicles (CLAUDE.md §9.2).
//!
//! A vehicle is its own entity ([`Vehicle`], `World::vehicles`), not a worm variant. A worm
//! boards one with `Command::ToggleVehicle` (E) when it stands within reach of an empty
//! one, or by firing a call-in weapon (`LaunchKind::VehicleEntry`), which drops the vehicle
//! beside it. The rider's movement is `MovementMode::Riding`: it moves with the vehicle,
//! and the vehicle gets the turn's movement input. The rider still aims and fires, from
//! the vehicle's hull, but only the vehicle's own weapons (`VehicleOnly`). `CycleVariant`
//! (R) switches between them.
//!
//! - **Tracked** (tank): drives with ←/→ (or A/D) at `speed` px/tick, climbing steps up to
//!   `maxStepPx`; off a ledge it falls. A hard landing hurts it.
//! - **Rotor** (helicopter): climbs with Enter or W while it has fuel and a rider at the
//!   controls, strafes with ←/→ (or A/D), and falls otherwise. Fuel burns while powered and
//!   airborne (`scheme.vehicles.fuelScale`).
//! - **Damage:** only explosions hurt vehicles, scaled by `damageScale`; the rider is
//!   shielded inside. Projectiles stop on vehicles (not on the shooter's own).
//! - **Destruction:** at 0 health the vehicle is removed, the rider is thrown out, and its
//!   `wreck` blast weapon goes off there. In the sea or off the map it sinks with no blast.
//! - **Turn end:** riders are ejected unless `scheme.vehicles.persistBetweenTurns`, or
//!   they are in a submarine under the sea (getting out there would drown them, so E
//!   doesn't work there either).
//! - **Hover** (hovercraft): drives like the tank, but the sea surface is ground, and on
//!   ice or water it glides on after the controls are let go.
//! - **Walker** (mech): walks like the tank and jumps with Enter or W.
//! - **Submarine:** under the sea it moves in any direction (←/→ or A/D, W/Enter up, S
//!   down), easing to its speed, and never surfaces. On land it is stranded.
//! - **Burrow** (drill rig): drives like the tank. A wall in its way, or S held, makes it
//!   drill a tunnel its own size, burning fuel; gravity takes it down the shaft.

use crate::effects::{self, EffectCtx};
use crate::worm::MovementMode;
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::vehicle::Movement;
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Buttons, SimEvent, VehicleId, VehicleKindId, WormId};

/// Match-wide vehicle settings (state), from the scheme's `vehicles` section.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VehicleRules {
    /// Vehicles may be called in.
    pub enabled: bool,
    /// Riders keep their vehicle between turns.
    pub persist: bool,
    /// Fuel multiplier.
    pub fuel_scale: Fx,
}

impl Default for VehicleRules {
    fn default() -> Self {
        VehicleRules {
            enabled: true,
            persist: false,
            fuel_scale: Fx::ONE,
        }
    }
}

/// A vehicle in the world.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Vehicle {
    /// Kind (index into `Content::vehicles`).
    pub kind: VehicleKindId,
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Collision radius, px (copied from its kind).
    pub radius: Fx,
    /// Multiplier on explosive damage (copied from its kind).
    pub damage_scale: Fx,
    /// Velocity, px/tick.
    pub vel: Vec2Fx,
    /// Hit points.
    pub health: Fx,
    /// Fuel left, ticks of powered flight.
    pub fuel: Fx,
    /// Who is inside.
    pub rider: Option<WormId>,
    /// `-1` or `1`.
    pub facing: i8,
    /// On the ground (not falling or flying).
    pub grounded: bool,
    /// Which of its weapons is selected.
    pub weapon: u8,
}

/// Air between a vehicle's hull and a worm that can board it, px.
pub const BOARD_REACH: Fx = Fx::from_int(10);
/// Landing faster than this hurts, px/tick.
const SAFE_LANDING: Fx = Fx::from_int(6);

fn kind<'c>(content: &'c Content, v: &Vehicle) -> Option<&'c tt_content::vehicle::ResolvedVehicle> {
    content.vehicles.get(v.kind.0 as usize)
}

impl World {
    /// The vehicle `worm` is riding.
    pub fn vehicle_of(&self, worm: WormId) -> Option<(VehicleId, &Vehicle)> {
        self.vehicles.iter().find(|(_, v)| v.rider == Some(worm))
    }

    /// Drop a new vehicle of `kind` with its feet at `feet` (empty).
    pub fn spawn_vehicle(
        &mut self,
        content: &Content,
        kind: VehicleKindId,
        feet: Vec2Fx,
    ) -> Option<VehicleId> {
        let k = content.vehicles.get(kind.0 as usize)?;
        let fuel =
            Fx::from_int(k.fuel_ticks.min(i32::MAX as u32) as i32) * self.rules.vehicles.fuel_scale;
        // On a slope the hull's disk would overlap the ground under the feet; lift it clear
        // (up to its diameter), or its first move would hit at once and leave it stuck
        // (#604). Buried deeper than that, it stays where it was put.
        let mut pos = feet - Vec2Fx::new(Fx::ZERO, k.radius_px);
        let top = pos - Vec2Fx::new(Fx::ZERO, k.radius_px * 2);
        while self.terrain.circle_overlaps(pos, k.radius_px) && pos.y > top.y {
            pos.y -= Fx::ONE;
        }
        if self.terrain.circle_overlaps(pos, k.radius_px) {
            pos = feet - Vec2Fx::new(Fx::ZERO, k.radius_px);
        }
        Some(self.vehicles.insert(Vehicle {
            kind,
            pos,
            radius: k.radius_px,
            damage_scale: k.damage_scale,
            vel: Vec2Fx::ZERO,
            health: k.health,
            fuel,
            rider: None,
            facing: 1,
            grounded: false,
            weapon: 0,
        }))
    }

    /// Put `worm` in vehicle `id` (which must be empty): it rides, and the turn's weapon
    /// becomes the vehicle's selected one.
    pub fn board(&mut self, content: &Content, worm: WormId, id: VehicleId) -> bool {
        let Some(v) = self.vehicles.get(id) else {
            return false;
        };
        if v.rider.is_some() {
            return false;
        }
        let (pos, facing) = (v.pos, v.facing);
        let Some(w) = self.worms.get_mut(worm) else {
            return false;
        };
        if !w.is_alive() {
            return false;
        }
        w.motion.mode = MovementMode::Riding;
        w.pos = pos;
        w.vel = Vec2Fx::ZERO;
        w.motion.facing = if facing < 0 {
            crate::worm::Facing::Left
        } else {
            crate::worm::Facing::Right
        };
        if let Some(v) = self.vehicles.get_mut(id) {
            v.rider = Some(worm);
        }
        self.select_vehicle_weapon(content, id);
        self.events.push(SimEvent::VehicleToggled {
            vehicle: id,
            worm,
            entered: true,
        });
        true
    }

    /// Make the vehicle's selected weapon the turn's weapon (when its rider is active).
    fn select_vehicle_weapon(&mut self, content: &Content, id: VehicleId) {
        let Some(v) = self.vehicles.get(id) else {
            return;
        };
        let active = self.active.is_some_and(|a| Some(a.worm) == v.rider);
        let wid = kind(content, v)
            .and_then(|k| k.weapons.get(v.weapon as usize))
            .and_then(|w| content.weapons.id_of(w));
        if active && self.turn.shots == 0 {
            self.turn.weapon = wid;
            self.turn.fuse_seconds = 0;
            self.turn.target = None;
        }
    }

    /// Get out: the rider stands on top of the vehicle, falling from there.
    pub fn unboard(&mut self, id: VehicleId) {
        let Some(v) = self.vehicles.get_mut(id) else {
            return;
        };
        let Some(worm) = v.rider.take() else {
            return;
        };
        let r = v.radius;
        let top = v.pos - Vec2Fx::new(Fx::ZERO, r + self.rules.movement.radius + Fx::ONE);
        if let Some(w) = self.worms.get_mut(worm) {
            if w.motion.mode == MovementMode::Riding {
                w.motion.mode = MovementMode::Air;
                w.motion.peak_y = top.y;
                w.pos = top;
                w.vel = Vec2Fx::ZERO;
            }
        }
        self.events.push(SimEvent::VehicleToggled {
            vehicle: id,
            worm,
            entered: false,
        });
    }

    /// Whether every vehicle is at rest (for `is_quiet`).
    pub(crate) fn vehicles_quiet(&self) -> bool {
        self.vehicles
            .iter()
            .all(|(_, v)| v.grounded && v.vel == Vec2Fx::ZERO)
    }
}

/// `E`: get out, or into the nearest empty vehicle within reach.
pub(crate) fn toggle(world: &mut World, content: &Content, worm: WormId) {
    if let Some((id, v)) = world.vehicle_of(worm) {
        // Out of a submarine under the sea would be drowning: not allowed.
        if submerged(&world.terrain, v) {
            return;
        }
        world.unboard(id);
        // Back on foot: a vehicle weapon is no longer in hand.
        let vehicle_weapon = world.turn.weapon.is_some_and(|wid| {
            content
                .weapons
                .get(wid)
                .is_some_and(|w| w.tags.contains(&tt_content::weapon::Tag::VehicleOnly))
        });
        if vehicle_weapon && world.turn.shots == 0 {
            world.turn.weapon = None;
        }
        return;
    }
    if let Some(id) = world.boardable_vehicle(content, worm) {
        world.board(content, worm, id);
    }
}

impl World {
    /// The nearest empty vehicle `worm` could board with E: it is walking and within
    /// [`BOARD_REACH`] of the hull.
    pub fn boardable_vehicle(&self, content: &Content, worm: WormId) -> Option<VehicleId> {
        let w = self.worms.get(worm)?;
        if w.motion.mode != MovementMode::Walk {
            return None;
        }
        let (pos, r) = (w.pos, self.rules.movement.radius);
        self.vehicles
            .iter()
            .filter(|(_, v)| v.rider.is_none())
            .filter_map(|(id, v)| {
                let reach = kind(content, v)?.radius_px + r + BOARD_REACH;
                let d = (v.pos - pos).length();
                (d <= reach).then_some((d, id))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, id)| id)
    }

    /// Whether `Command::ToggleVehicle` would do something for `worm` now: it rides a
    /// vehicle it may leave (not a submarine under the sea), or can board one. The input mapper uses this to give E to the vehicle
    /// rather than to weapon cycling (#153).
    pub fn vehicle_toggle_available(&self, content: &Content, worm: WormId) -> bool {
        match self.vehicle_of(worm) {
            Some((_, v)) => !submerged(&self.terrain, v),
            None => self.boardable_vehicle(content, worm).is_some(),
        }
    }
}

/// `R` while riding: the vehicle's next weapon.
pub(crate) fn cycle_weapon(world: &mut World, content: &Content, worm: WormId) {
    let Some((id, v)) = world.vehicle_of(worm) else {
        return;
    };
    let n = kind(content, v).map_or(1, |k| k.weapons.len().max(1)) as u8;
    if let Some(v) = world.vehicles.get_mut(id) {
        v.weapon = (v.weapon + 1) % n;
    }
    world.select_vehicle_weapon(content, id);
}

/// Top of the ground in column `x` within `step` px of `y` (nearest first). With `sea`,
/// rows from `sea` down count as ground too (a hovercraft rides the surface).
fn ground_near(
    t: &tt_terrain::Terrain,
    x: i32,
    y: i32,
    step: i32,
    sea: Option<i32>,
) -> Option<i32> {
    let solid = |g: i32| t.is_solid(x, g) || sea.is_some_and(|s| g >= s);
    let top = |g: i32| solid(g) && !solid(g - 1);
    (0..=step).find_map(|d| {
        if top(y + d) {
            Some(y + d)
        } else if d > 0 && top(y - d) {
            Some(y - d)
        } else {
            None
        }
    })
}

/// Drive `dx` px along the ground, settling onto it within `step` px; off a ledge it
/// rolls on and falls. Returns `false` when a wall blocks it.
fn drive(
    v: &mut Vehicle,
    t: &tt_terrain::Terrain,
    r: Fx,
    dx: Fx,
    step: u32,
    sea: Option<i32>,
) -> bool {
    let nx = v.pos.x + dx;
    let feet = (v.pos.y + r).floor_int() as i32;
    let col = nx.floor_int() as i32;
    match ground_near(t, col, feet, step as i32, sea) {
        Some(gy) => {
            let np = Vec2Fx::new(nx, Fx::from_int(gy) - r);
            // The upper body must be clear (a wall blocks).
            let body = np - Vec2Fx::new(Fx::ZERO, r / 3);
            if t.circle_overlaps(body, r * 2 / 3) {
                return false;
            }
            v.pos = np;
            true
        }
        None if !t.is_solid(col, feet) => {
            // Off a ledge: roll forward and fall.
            v.pos.x = nx;
            v.grounded = false;
            true
        }
        None => false,
    }
}

/// Where a submarine of radius `r` called in near `x` enters the sea: the centre of the
/// nearest column (nearest first, left before right) whose water is open at the surface
/// and at least `2r + 4` px deep, `r + 2` px under the surface. `None` without such sea.
pub fn sea_launch_point(t: &tt_terrain::Terrain, x: Fx, r: Fx) -> Option<Vec2Fx> {
    let (w, h) = (t.width() as i32, t.height() as i32);
    let sea = t.water_level.ceil_int() as i32;
    let need = (r * 2).ceil_int() as i32 + 4;
    if sea < 0 || sea + need >= h {
        return None;
    }
    let pad = r.ceil_int() as i32 + 1;
    let open = |c: i32| {
        (c - pad..=c + pad)
            .all(|cx| (0..w).contains(&cx) && (sea - 1..sea + need).all(|y| !t.is_solid(cx, y)))
    };
    let x0 = x.floor_int() as i32;
    (0..w).find_map(|d| {
        [x0 - d, x0 + d]
            .into_iter()
            .find(|&c| open(c))
            .map(|c| Vec2Fx::new(Fx::from_int(c) + Fx::HALF, t.water_level + r + Fx::TWO))
    })
}

/// A body whose centre is below the sea surface: only a submarine survives there.
fn submerged(t: &tt_terrain::Terrain, v: &Vehicle) -> bool {
    v.pos.y >= t.water_level
}

/// Carve a tunnel disk (drill rig), like an explosion's crater but without the blast.
fn drill(world: &mut World, at: Vec2Fx, r: Fx) {
    let c = tt_proto::IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32);
    let radius = r.round_int().clamp(1, 64) as u32;
    let region = world.terrain.carve_circle(c, radius);
    if region.is_empty() {
        return;
    }
    world
        .terrain
        .detach_islands(region, &tt_terrain::DebrisConfig::default());
    crate::liquid::wake_region(world, region);
    world.events.push(SimEvent::TerrainCarved {
        center: c,
        radius: radius as u16,
    });
}

/// Advance every vehicle one tick, in index order. `control` is the active rider's
/// buttons, if the active worm is riding and may move.
pub(crate) fn step_all(world: &mut World, content: &Content, control: Option<(WormId, Buttons)>) {
    let ids: Vec<VehicleId> = world.vehicles.iter().map(|(id, _)| id).collect();
    for id in ids {
        step_one(world, content, id, control);
    }
}

fn step_one(
    world: &mut World,
    content: &Content,
    id: VehicleId,
    control: Option<(WormId, Buttons)>,
) {
    let Some(mut v) = world.vehicles.get(id).cloned() else {
        return;
    };
    let Some(k) = kind(content, &v).cloned() else {
        return;
    };
    let manned = v.rider.is_some() && control.is_some_and(|(w, _)| Some(w) == v.rider);
    let fuelled = k.fuel_ticks == 0 || v.fuel > Fx::ZERO;
    let pressed = control
        .filter(|(w, _)| Some(*w) == v.rider)
        .map(|(_, b)| b)
        .unwrap_or(Buttons::empty());
    // Drill rig: carve ahead (a wall in the way) or below (S held) before moving, so the
    // ordinary drive and gravity below carry it into the tunnel.
    if let Movement::Burrow { speed, .. } = k.movement {
        let r = k.radius_px;
        let left = pressed.intersects(Buttons::LEFT | Buttons::V_LEFT);
        let right = pressed.intersects(Buttons::RIGHT | Buttons::V_RIGHT);
        let dir = i32::from(right) - i32::from(left);
        if manned && fuelled && v.grounded {
            let mut dug = false;
            // The tunnel is a little wider than the hull (the drive test is a pixel
            // stricter than the body), so the rig never sticks on its own tunnel's rim.
            let bore = r + Fx::TWO;
            if pressed.contains(Buttons::V_DOWN) {
                drill(world, v.pos + Vec2Fx::new(Fx::ZERO, Fx::ONE), bore);
                dug = true;
            } else if dir != 0 {
                let ahead = Vec2Fx::new(v.pos.x + speed * Fx::from_int(dir), v.pos.y);
                let body = ahead - Vec2Fx::new(Fx::ZERO, r / 3);
                if world.terrain.circle_overlaps(body, r * 2 / 3 + Fx::ONE) {
                    drill(world, ahead - Vec2Fx::new(Fx::ZERO, Fx::ONE), bore);
                    dug = true;
                }
            }
            if dug && k.fuel_ticks > 0 {
                v.fuel = (v.fuel - Fx::ONE).max(Fx::ZERO);
            }
        }
    }
    let t = &world.terrain;
    let r = k.radius_px;
    let g = world.rules.movement.gravity * world.env_gravity();
    let buttons = pressed;
    let left = buttons.intersects(Buttons::LEFT | Buttons::V_LEFT);
    let right = buttons.intersects(Buttons::RIGHT | Buttons::V_RIGHT);
    let dir = i32::from(right) - i32::from(left);
    if dir != 0 {
        v.facing = dir as i8;
    }
    let sea_row = t.water_level.floor_int() as i32;
    let mut landed_hard = Fx::ZERO;
    // Moved under its own power this tick (no generic gravity step).
    let mut swum = false;
    match k.movement {
        Movement::Tracked { speed, max_step_px }
        | Movement::Burrow { speed, max_step_px }
        | Movement::Walker {
            speed, max_step_px, ..
        } => {
            if v.grounded && dir != 0 {
                drive(&mut v, t, r, speed * Fx::from_int(dir), max_step_px, None);
            }
            if let Movement::Walker { speed, jump, .. } = k.movement {
                if v.grounded && buttons.intersects(Buttons::JUMP | Buttons::V_UP) {
                    v.vel = Vec2Fx::new(speed * 2 * Fx::from_int(v.facing as i32), -jump);
                    v.grounded = false;
                }
            }
            // Ground carved away underneath?
            let feet = (v.pos.y + r).floor_int() as i32;
            if v.grounded && ground_near(t, v.pos.x.floor_int() as i32, feet, 2, None).is_none() {
                v.grounded = false;
            }
        }
        Movement::Hover { speed, max_step_px } => {
            let sea = Some(sea_row);
            // A rising sea lifts it.
            if v.pos.y + r > t.water_level {
                v.pos.y = t.water_level - r;
                v.vel.y = Fx::ZERO;
                v.grounded = true;
            }
            if v.grounded {
                let feet = (v.pos.y + r).floor_int() as i32;
                let col = v.pos.x.floor_int() as i32;
                let slick =
                    feet >= sea_row || t.material_at(col, feet) == tt_terrain::materials::ICE;
                if dir != 0 {
                    v.vel.x = speed * Fx::from_int(dir);
                } else if slick {
                    // Glide on, slowing.
                    v.vel.x -= v.vel.x / 16;
                    if v.vel.x.abs() < Fx::from_ratio(1, 64) {
                        v.vel.x = Fx::ZERO;
                    }
                } else {
                    v.vel.x = Fx::ZERO;
                }
                v.vel.y = Fx::ZERO;
                let dx = v.vel.x;
                if dx != Fx::ZERO && !drive(&mut v, t, r, dx, max_step_px, sea) {
                    v.vel.x = Fx::ZERO;
                }
                let feet = (v.pos.y + r).floor_int() as i32;
                if v.grounded && ground_near(t, v.pos.x.floor_int() as i32, feet, 2, sea).is_none()
                {
                    v.grounded = false;
                }
            }
        }
        Movement::Submarine { speed } if submerged(t, &v) => {
            swum = true;
            let up = buttons.intersects(Buttons::V_UP | Buttons::JUMP);
            let down = buttons.contains(Buttons::V_DOWN);
            let target = if manned {
                Vec2Fx::new(
                    speed * Fx::from_int(dir),
                    speed * Fx::from_int(i32::from(down) - i32::from(up)),
                )
            } else {
                Vec2Fx::ZERO
            };
            v.vel += (target - v.vel) / 8;
            if v.vel.length() < Fx::from_ratio(1, 64) {
                v.vel = Vec2Fx::ZERO;
            }
            let mut to = v.pos + v.vel;
            // It stays under: the centre never rises above the surface.
            let ceiling = t.water_level + Fx::ONE;
            if to.y < ceiling {
                to.y = ceiling;
                v.vel.y = v.vel.y.max(Fx::ZERO);
            }
            match t.swept_circle(v.pos, to, r) {
                Some(hit) => {
                    v.pos = hit.pos;
                    if let Some(n) = hit.normal.map(|n| n.vec) {
                        let vn = v.vel.dot(n);
                        if vn < Fx::ZERO {
                            v.vel -= n * vn;
                        }
                    } else {
                        v.vel = Vec2Fx::ZERO;
                    }
                }
                None => v.pos = to,
            }
            // At rest it counts as settled.
            v.grounded = v.vel == Vec2Fx::ZERO;
        }
        // Out of the water a submarine is stranded: it only falls.
        Movement::Submarine { .. } => {}
        Movement::Rotor {
            thrust,
            strafe,
            max_speed,
        } => {
            let climbing = buttons.intersects(Buttons::V_UP | Buttons::JUMP);
            if manned && fuelled && (climbing || !v.grounded || dir != 0) {
                let up = if climbing { thrust } else { g }; // hover when not climbing
                v.vel += Vec2Fx::new(strafe * Fx::from_int(dir), g - up);
                v.vel = v.vel - v.vel / 32; // air drag
                let s = v.vel.length();
                if s > max_speed {
                    v.vel *= max_speed / s;
                }
                if k.fuel_ticks > 0 {
                    v.fuel = (v.fuel - Fx::ONE).max(Fx::ZERO);
                }
                v.grounded = false;
            }
        }
    }
    // Ballistics (falling, flying) with swept collision.
    if !v.grounded && !swum {
        if !matches!(k.movement, Movement::Rotor { .. })
            || !(v.rider.is_some() && control.is_some_and(|(w, _)| Some(w) == v.rider))
            || (k.fuel_ticks > 0 && v.fuel <= Fx::ZERO)
        {
            v.vel.y += g;
        }
        let mut to = v.pos + v.vel;
        // A hovercraft lands on the sea.
        if matches!(k.movement, Movement::Hover { .. }) && to.y + r >= t.water_level {
            to.y = t.water_level - r;
        }
        match t.swept_circle(v.pos, to, r) {
            Some(hit) => {
                let up = hit
                    .normal
                    .map(|n| n.vec)
                    .unwrap_or(Vec2Fx::new(Fx::ZERO, -Fx::ONE));
                v.pos = hit.pos;
                if up.y < -Fx::HALF {
                    landed_hard = v.vel.y - SAFE_LANDING;
                    v.vel = Vec2Fx::ZERO;
                    v.grounded = true;
                } else {
                    // A wall or ceiling: stop that way.
                    let vn = v.vel.dot(up);
                    if vn < Fx::ZERO {
                        v.vel -= up * vn;
                    }
                }
            }
            None => {
                v.pos = to;
                if matches!(k.movement, Movement::Hover { .. }) && to.y + r >= t.water_level {
                    v.vel.y = Fx::ZERO;
                    v.grounded = true;
                }
            }
        }
    }
    let (w, h) = (
        Fx::from_int(t.width() as i32),
        Fx::from_int(t.height() as i32),
    );
    // The map's sides are walls to a vehicle (#672): driven, flown or knocked into one, it
    // stops against it rather than leaving the map and being lost.
    let (lo, hi) = (r, w - r);
    if v.pos.x < lo {
        v.pos.x = lo;
        v.vel.x = v.vel.x.max(Fx::ZERO);
    } else if v.pos.x > hi {
        v.pos.x = hi;
        v.vel.x = v.vel.x.min(Fx::ZERO);
    }
    let swims = matches!(k.movement, Movement::Submarine { .. });
    let t_sea = t.water_level;
    let sunk =
        (!swims && v.pos.y >= t.water_level) || v.pos.y >= h || v.pos.x < Fx::ZERO || v.pos.x >= w;
    if landed_hard > Fx::ZERO {
        let dmg = landed_hard * Fx::from_int(8);
        v.health = (v.health - dmg * k.damage_scale).max(Fx::ZERO);
    }
    // The rider rides along.
    if let Some(rider) = v.rider {
        if let Some(worm) = world.worms.get_mut(rider) {
            worm.pos = v.pos;
            worm.vel = Vec2Fx::ZERO;
            worm.motion.facing = if v.facing < 0 {
                crate::worm::Facing::Left
            } else {
                crate::worm::Facing::Right
            };
        }
    }
    let destroyed = v.health <= Fx::ZERO;
    let pos = v.pos;
    if let Some(slot) = world.vehicles.get_mut(id) {
        *slot = v;
    }
    if sunk || destroyed {
        world.unboard(id);
        world.vehicles.remove(id);
        // Into the sea: the biggest splash there is (#515).
        if sunk && !swims && pos.y >= t_sea {
            world.events.push(SimEvent::Splash {
                pos: Vec2Fx::new(pos.x, t_sea),
                strength: Fx::ONE,
            });
        }
        if destroyed && !sunk {
            crate::crafting::wreck(world, pos);
            if let Some(blast) = content.weapons.id_of(&k.wreck) {
                let ctx = EffectCtx {
                    weapon: blast,
                    owner: None,
                    dir: Vec2Fx::ZERO,
                    immune: None,
                };
                effects::run(world, content, &ctx, pos);
            }
        }
    }
}

/// Turn end: riders get out unless the scheme keeps them in, or they are in a submarine
/// under the sea.
pub(crate) fn end_turn(world: &mut World) {
    if world.rules.vehicles.persist {
        return;
    }
    let ids: Vec<VehicleId> = world
        .vehicles
        .iter()
        // A submarine under the sea keeps its crew: getting out would drown them.
        .filter(|(_, v)| v.rider.is_some() && !submerged(&world.terrain, v))
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        world.unboard(id);
    }
}

/// Earliest `t ∈ [0, 1]` at which the segment `a → a + d` (thickened by `r`) touches a
/// vehicle other than the one `owner` rides, and which one.
pub(crate) fn first_hit(
    world: &World,
    content: &Content,
    a: Vec2Fx,
    d: Vec2Fx,
    r: Fx,
    owner: Option<WormId>,
) -> Option<(Fx, VehicleId)> {
    let mut best: Option<(Fx, VehicleId)> = None;
    for (id, v) in world.vehicles.iter() {
        if owner.is_some() && v.rider == owner {
            continue;
        }
        let _ = content;
        if let Some(t) = crate::projectile::segment_disk(a, d, v.pos, v.radius + r) {
            if best.is_none_or(|(b, _)| t < b) {
                best = Some((t, id));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnPhase};
    use tt_proto::{Command, IVec2, PlayerId, PlayerInput, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    /// Flat ground at y = 200, two teams of two, played up to the first Aim.
    fn game(c: &Content) -> World {
        let mut t = Terrain::new(1024, 256, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 200..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(250);
        let spawns: Vec<IVec2> = (0..8).map(|i| IVec2::new(80 + i * 120, 199)).collect();
        game_on(c, t, &spawns)
    }

    /// Land (soil from y = 200) for x < 400, then open sea from `sea` px down to a sea bed
    /// at y = 480. Every worm starts on the land.
    fn coast(c: &Content, sea: i32) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            let top = if x < 400 { 200 } else { 480 };
            for y in top..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(sea);
        let spawns: Vec<IVec2> = (0..8).map(|i| IVec2::new(40 + i * 40, 199)).collect();
        game_on(c, t, &spawns)
    }

    fn game_on(c: &Content, mut t: Terrain, spawns: &[IVec2]) -> World {
        t.finish_tick();
        let mut w = World::with_terrain(4, c, t);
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
        w.setup_match(&teams, spawns, Fx::from_int(100))
            .expect("setup");
        while !matches!(w.turn.phase, TurnPhase::Aim) {
            w.step(&TickInput::empty(w.tick, 2), c);
        }
        w
    }

    fn press(w: &mut World, c: &Content, input: PlayerInput, n: u32) {
        let p = w.active.map_or(0, |a| a.player.0 as usize);
        for _ in 0..n {
            let mut t = TickInput::empty(w.tick, 2);
            t.players[p] = input.clone();
            w.step(&t, c);
            w.events.drain().for_each(drop);
        }
    }

    fn cmd(c: Command) -> PlayerInput {
        PlayerInput {
            command: Some(c),
            ..PlayerInput::EMPTY
        }
    }

    fn buttons(b: Buttons) -> PlayerInput {
        PlayerInput {
            buttons: b,
            ..PlayerInput::EMPTY
        }
    }

    /// Call in `kind` with the active worm (unlocking the call-in's delay first).
    fn call(w: &mut World, c: &Content, kind: &str) -> (WormId, VehicleId) {
        w.turn.turn_number = 20; // past the weapon's delay_turns
        let weapon = c
            .weapons
            .id_of(&alloc::format!("call_{kind}"))
            .expect("call-in");
        press(w, c, cmd(Command::SelectWeapon { weapon }), 1);
        press(w, c, buttons(Buttons::FIRE), 1);
        press(w, c, PlayerInput::EMPTY, 30);
        let me = w.active.expect("active").worm;
        let (id, _) = w.vehicle_of(me).expect("boarded");
        (me, id)
    }

    #[test]
    fn driving_into_the_side_of_the_map_stops_against_it() {
        let c = content();
        let mut w = game(&c);
        let (me, id) = call(&mut w, &c, "tank");
        w.vehicles.get_mut(id).expect("tank").pos.x = Fx::from_int(990);
        press(&mut w, &c, buttons(Buttons::RIGHT), 240);
        let v = w.vehicles.get(id).expect("the tank survives the wall");
        assert!(v.health > Fx::ZERO);
        assert!(v.pos.x <= Fx::from_int(1024) - v.radius, "{:?}", v.pos.x);
        assert!(v.pos.x > Fx::from_int(1000), "it drove up to the wall");
        assert!(w.worms.get(me).expect("rider").is_alive());
    }

    #[test]
    fn calling_in_a_tank_boards_it_and_is_not_a_shot() {
        let c = content();
        let mut w = game(&c);
        let (me, id) = call(&mut w, &c, "tank");
        assert_eq!(
            w.worms.get(me).expect("w").motion.mode,
            MovementMode::Riding
        );
        assert_eq!(w.turn.phase, TurnPhase::Aim, "still this worm's turn");
        assert_eq!(w.turn.weapon, c.weapons.id_of("tank_cannon"));
        assert!(
            w.vehicles.get(id).expect("v").grounded,
            "it settled on the ground"
        );
        // On-foot weapons are refused while riding; the other vehicle weapon is not.
        let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
        press(
            &mut w,
            &c,
            cmd(Command::SelectWeapon { weapon: bazooka }),
            1,
        );
        assert_eq!(w.turn.weapon, c.weapons.id_of("tank_cannon"));
        press(&mut w, &c, cmd(Command::CycleVariant), 1);
        assert_eq!(w.turn.weapon, c.weapons.id_of("tank_mg"));
    }

    #[test]
    fn the_cannon_fires_clear_of_its_own_hull() {
        let c = content();
        let mut w = game(&c);
        let (_, id) = call(&mut w, &c, "tank");
        let hull = w.vehicles.get(id).expect("v").pos;
        press(
            &mut w,
            &c,
            cmd(Command::SetAim {
                angle: tt_proto::AimAngle(1500),
            }),
            1,
        );
        // Face the middle of the map, so the shell lands on it.
        let inward = if hull.x > Fx::from_int(512) {
            Buttons::LEFT
        } else {
            Buttons::RIGHT
        };
        press(&mut w, &c, buttons(inward), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 1);
        let p = w.active.map_or(0, |a| a.player.0 as usize);
        let (mut boom, mut fired) = (None, false);
        for i in 0..400 {
            let mut t = TickInput::empty(w.tick, 2);
            if i < 6 {
                t.players[p].buttons = Buttons::FIRE;
            }
            w.step(&t, &c);
            for e in w.events.drain() {
                match e {
                    SimEvent::Explosion { pos, .. } => {
                        boom.get_or_insert(pos);
                    }
                    SimEvent::Fired { .. } => fired = true,
                    _ => {}
                }
            }
        }
        assert!(fired, "the cannon fired");
        let at = boom.expect("the shell landed");
        assert!(
            (at - hull).length() > Fx::from_int(60),
            "hit far away: {at:?} vs {hull:?}"
        );
        assert_eq!(
            w.vehicles.get(id).expect("v").health,
            Fx::from_int(150),
            "own hull untouched"
        );
    }

    #[test]
    fn the_tank_drives_and_its_rider_follows() {
        let c = content();
        let mut w = game(&c);
        let (me, id) = call(&mut w, &c, "tank");
        let x0 = w.vehicles.get(id).expect("v").pos.x;
        press(&mut w, &c, buttons(Buttons::RIGHT), 60);
        let v = w.vehicles.get(id).expect("v");
        assert!(
            v.pos.x > x0 + Fx::from_int(30),
            "drove right: {:?} → {:?}",
            x0,
            v.pos.x
        );
        assert!(v.grounded);
        assert_eq!(w.worms.get(me).expect("w").pos, v.pos);
    }

    #[test]
    fn blasts_hurt_the_vehicle_not_the_rider_and_a_wreck_throws_it_out() {
        let c = content();
        let mut w = game(&c);
        let (me, id) = call(&mut w, &c, "tank");
        let at = w.vehicles.get(id).expect("v").pos + Vec2Fx::from_ints(20, 0);
        let spec = tt_content::weapon::ExplosionSpec {
            damage: Fx::from_int(40),
            radius_px: Fx::from_int(40),
            falloff: tt_content::weapon::Falloff::None,
            knockback: Fx::ZERO,
            terrain_radius_px: Fx::ZERO,
            shake: Fx::ZERO,
        };
        crate::projectile::explode(&mut w, at, &spec, tt_proto::DamageSource::Environment, None);
        let v = w.vehicles.get(id).expect("v");
        assert_eq!(
            v.health,
            Fx::from_int(150) - Fx::from_int(40) * v.damage_scale
        );
        assert_eq!(
            w.worms.get(me).expect("w").health,
            Fx::from_int(100),
            "shielded"
        );
        // Finish it off: the wreck blast throws the rider out and hurts it.
        w.vehicles.get_mut(id).expect("v").health = Fx::ONE;
        crate::projectile::explode(&mut w, at, &spec, tt_proto::DamageSource::Environment, None);
        press(&mut w, &c, PlayerInput::EMPTY, 2);
        assert!(w.vehicles.get(id).is_none(), "wrecked");
        let worm = w.worms.get(me).expect("w");
        assert_ne!(worm.motion.mode, MovementMode::Riding);
        assert!(worm.health < Fx::from_int(100), "caught in the wreck");
    }

    #[test]
    fn the_helicopter_climbs_on_fuel_and_falls_without() {
        let c = content();
        let mut w = game(&c);
        let (_, id) = call(&mut w, &c, "helicopter");
        let y0 = w.vehicles.get(id).expect("v").pos.y;
        press(&mut w, &c, buttons(Buttons::V_UP), 40);
        let up = w.vehicles.get(id).expect("v").clone();
        assert!(
            up.pos.y < y0 - Fx::from_int(20),
            "climbed: {y0:?} → {:?}",
            up.pos.y
        );
        assert!(up.fuel < Fx::from_int(900), "burned fuel");
        w.vehicles.get_mut(id).expect("v").fuel = Fx::ZERO;
        press(&mut w, &c, buttons(Buttons::V_UP), 120);
        let v = w.vehicles.get(id).expect("v");
        assert!(v.grounded, "fell back down without fuel");
    }

    #[test]
    fn a_helicopter_called_in_on_a_slope_takes_off() {
        // #604: flat at y = 200 up to x = 300, then a 45° rise to y = 100 at x = 400.
        let c = content();
        let mut t = Terrain::new(1024, 256, &MaterialTable::standard());
        for x in 0..1024 {
            let top = 200 - (x - 300).clamp(0, 100);
            for y in top..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(250);
        let spawns: Vec<IVec2> = (0..8).map(|i| IVec2::new(500 + i * 60, 99)).collect();
        let mut w = game_on(&c, t, &spawns);
        // Put the turn's mole on the slope and let it settle there.
        let me = w.active.expect("active").worm;
        w.worms.get_mut(me).expect("mole").pos = Vec2Fx::from_ints(350, 140);
        press(&mut w, &c, PlayerInput::EMPTY, 30);
        let at = w.worms.get(me).expect("mole").pos;
        assert!((at.x.floor_int() - 350).abs() < 4, "on the slope: {at:?}");
        let (_, id) = call(&mut w, &c, "helicopter");
        let v = w.vehicles.get(id).expect("v");
        assert!(
            !w.terrain.circle_overlaps(v.pos, v.radius),
            "dropped clear of the slope"
        );
        let y0 = v.pos.y;
        press(&mut w, &c, buttons(Buttons::V_UP), 40);
        let y1 = w.vehicles.get(id).expect("v").pos.y;
        assert!(y1 < y0 - Fx::from_int(20), "took off: {y0:?} → {y1:?}");
    }

    #[test]
    fn riders_get_out_at_turn_end_and_e_toggles() {
        let c = content();
        let mut w = game(&c);
        let (me, id) = call(&mut w, &c, "tank");
        press(&mut w, &c, cmd(Command::ToggleVehicle), 1);
        assert!(w.vehicle_of(me).is_none(), "got out");
        assert_eq!(w.turn.weapon, None, "no vehicle weapon on foot");
        press(&mut w, &c, PlayerInput::EMPTY, 40);
        press(&mut w, &c, cmd(Command::ToggleVehicle), 1);
        assert_eq!(w.vehicle_of(me).map(|(v, _)| v), Some(id), "got back in");
        // End the turn: thrown out (the scheme default does not persist).
        press(&mut w, &c, cmd(Command::SkipTurn), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 5);
        assert!(w.vehicle_of(me).is_none());
        assert!(w.vehicles.get(id).is_some(), "the tank stays on the map");
    }

    fn ammo(w: &mut World, c: &Content, id: &str) -> Option<u32> {
        let team = w.turn.team.expect("team");
        let wid = c.weapons.id_of(id).expect("weapon");
        w.weapon_status(c, team, wid).expect("status").ammo
    }

    #[test]
    fn a_hovercraft_drives_off_the_coast_onto_the_sea_and_glides() {
        let c = content();
        let mut w = coast(&c, 206);
        let (_, id) = call(&mut w, &c, "hovercraft");
        press(&mut w, &c, buttons(Buttons::RIGHT), 500);
        let v = w.vehicles.get(id).expect("afloat, not sunk");
        assert!(v.pos.x > Fx::from_int(420), "out on the sea: {:?}", v.pos);
        let r = v.radius;
        assert_eq!(v.pos.y, w.terrain.water_level - r, "riding the surface");
        assert!(v.grounded);
        // Let go: it glides on, then stops.
        let x0 = v.pos.x;
        press(&mut w, &c, PlayerInput::EMPTY, 10);
        let x1 = w.vehicles.get(id).expect("v").pos.x;
        assert!(x1 > x0 + Fx::from_int(3), "glides: {x0} → {x1}");
        press(&mut w, &c, PlayerInput::EMPTY, 200);
        assert_eq!(
            w.vehicles.get(id).expect("v").vel,
            Vec2Fx::ZERO,
            "comes to rest"
        );
        assert!(w.vehicles_quiet());
    }

    #[test]
    fn a_mech_jumps() {
        let c = content();
        let mut w = game(&c);
        let (_, id) = call(&mut w, &c, "mech");
        let y0 = w.vehicles.get(id).expect("v").pos.y;
        press(&mut w, &c, buttons(Buttons::JUMP), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 12);
        let v = w.vehicles.get(id).expect("v");
        assert!(
            v.pos.y < y0 - Fx::from_int(20),
            "airborne: {} vs {y0}",
            v.pos.y
        );
        press(&mut w, &c, PlayerInput::EMPTY, 120);
        let v = w.vehicles.get(id).expect("v");
        assert!(
            v.grounded && (v.pos.y - y0).abs() < Fx::ONE,
            "landed again: {:?} vs {y0}",
            v.pos
        );
        assert_eq!(
            v.health,
            c.vehicles[c.vehicle_id("mech").expect("mech") as usize].health,
            "a jump doesn't hurt"
        );
    }

    #[test]
    fn a_submarine_launches_into_the_sea_swims_and_keeps_its_crew() {
        let c = content();
        let mut w = coast(&c, 220);
        let (me, id) = call(&mut w, &c, "submarine");
        let v = w.vehicles.get(id).expect("launched");
        assert!(
            v.pos.x >= Fx::from_int(400) && v.pos.y > w.terrain.water_level,
            "{:?}",
            v.pos
        );
        let p0 = v.pos;
        press(&mut w, &c, buttons(Buttons::RIGHT | Buttons::V_DOWN), 120);
        let p1 = w.vehicles.get(id).expect("still there").pos;
        assert!(
            p1.x > p0.x + Fx::from_int(50) && p1.y > p0.y + Fx::from_int(50),
            "{p0:?} → {p1:?}"
        );
        // Up as far as it goes: it stays under.
        press(&mut w, &c, buttons(Buttons::V_UP), 300);
        let v = w.vehicles.get(id).expect("v");
        assert!(v.pos.y > w.terrain.water_level);
        // It can't be left under the sea, by E or by the turn ending.
        press(&mut w, &c, cmd(Command::ToggleVehicle), 1);
        assert!(w.vehicle_of(me).is_some(), "E refused under water");
        assert!(!w.vehicle_toggle_available(&c, me));
        // A torpedo runs under the sea.
        press(&mut w, &c, PlayerInput::EMPTY, 30);
        press(&mut w, &c, buttons(Buttons::FIRE), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 20);
        assert!(
            w.projectiles
                .iter()
                .any(|(_, p)| p.pos.y > w.terrain.water_level),
            "the torpedo is swimming"
        );
        press(&mut w, &c, cmd(Command::SkipTurn), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 600);
        assert_eq!(
            w.vehicle_of(me).map(|(v, _)| v),
            Some(id),
            "the crew stays in"
        );
        assert!(w.worms.get(me).expect("w").is_alive());
    }

    #[test]
    fn a_submarine_with_no_sea_to_launch_into_costs_nothing() {
        let c = content();
        let mut w = game(&c); // the sea is under solid ground
        w.turn.turn_number = 20;
        let before = ammo(&mut w, &c, "call_submarine");
        let weapon = c.weapons.id_of("call_submarine").expect("w");
        press(&mut w, &c, cmd(Command::SelectWeapon { weapon }), 1);
        press(&mut w, &c, buttons(Buttons::FIRE), 1);
        press(&mut w, &c, PlayerInput::EMPTY, 5);
        assert!(w.vehicles.is_empty());
        assert_eq!(ammo(&mut w, &c, "call_submarine"), before);
    }

    #[test]
    fn a_drill_rig_tunnels_through_a_wall_and_down() {
        let c = content();
        let mut w = game(&c);
        let me = w.active.expect("a").worm;
        // Start well inside the map, whichever spawn the turn order gave this worm.
        if let Some(wm) = w.worms.get_mut(me) {
            wm.pos.x = Fx::from_int(200);
            wm.motion.facing = crate::worm::Facing::Right;
        }
        let x = w.worms.get(me).expect("w").pos.x.floor_int() as i32;
        // A rock wall too tall to climb, just ahead.
        for wx in x + 30..x + 70 {
            for y in 120..200 {
                w.terrain.set(wx, y, m::ROCK);
            }
        }
        w.terrain.finish_tick();
        let (_, id) = call(&mut w, &c, "drill_rig");
        let fuel0 = w.vehicles.get(id).expect("v").fuel;
        press(&mut w, &c, buttons(Buttons::RIGHT), 400);
        let v = w.vehicles.get(id).expect("v");
        assert!(
            v.pos.x > Fx::from_int(x + 75),
            "through the wall: {:?}",
            v.pos
        );
        assert!(v.fuel < fuel0, "drilling burns fuel");
        let y0 = v.pos.y;
        press(&mut w, &c, buttons(Buttons::V_DOWN), 40);
        let v = w.vehicles.get(id).expect("v");
        assert!(
            v.pos.y > y0 + Fx::from_int(10),
            "down the shaft: {y0} → {}",
            v.pos.y
        );
        // Let go: it stops in its shaft.
        press(&mut w, &c, PlayerInput::EMPTY, 60);
        let y1 = w.vehicles.get(id).expect("v").pos.y;
        press(&mut w, &c, PlayerInput::EMPTY, 30);
        assert_eq!(w.vehicles.get(id).expect("v").pos.y, y1);
    }
}
