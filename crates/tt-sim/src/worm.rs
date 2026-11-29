//! Worm character controller (CLAUDE.md §4.4).
//!
//! Worms are not rigid bodies. A worm is a disk of [`MovementParams::radius`] whose centre is
//! [`Worm::pos`], and it is in one [`MovementMode`]:
//!
//! - **Walk** (grounded): moves whole pixels. Each pixel step may climb up to
//!   `max_step_px` and descend up to `max_step_px`. Anything steeper blocks the worm, and a
//!   bigger drop makes it walk off the edge into **Air**. `FINE` walks at a careful pace.
//! - **Air**: gravity and a swept circle against the terrain. Up-facing contacts land the
//!   worm and apply fall damage, `(drop − threshold) × scale`, capped. Steeper contacts
//!   remove the velocity into the surface, so the worm slides.
//! - Jump (`JUMP`), backflip (`JUMP` pressed again within `double_tap_ticks` of a jump), and
//!   back-jump (`BACK_JUMP`) set fixed velocities from the scheme parameters.
//! - Rope, jetpack and parachute are [`MovementMode`] variants reserved for Phase 3 (#30).
//!   Until then they behave like Air.
//!
//! Everything is integer/fixed-point and iterates in a fixed order.

use crate::world::EventQueue;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Buttons, DamageSource, SimEvent, WormId};
use tt_terrain::Terrain;

/// Tunable movement constants. Part of [`crate::Rules`] (state); schemes set them (#34).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MovementParams {
    /// Collision disk radius, px.
    pub radius: Fx,
    /// Walking speed, px/tick.
    pub walk_speed: Fx,
    /// Careful-step speed (`FINE` held), px/tick.
    pub fine_walk_speed: Fx,
    /// Highest step a walking worm climbs or descends per pixel of travel (`scheme.max_step_px`).
    pub max_step_px: u8,
    /// Gravity, px/tick².
    pub gravity: Fx,
    /// Terminal speed, px/tick (also bounds sweep cost).
    pub max_speed: Fx,
    /// Forward jump velocity (x is along the facing direction), px/tick.
    pub jump: Vec2Fx,
    /// Backflip velocity (x is along the facing direction, so negative goes backwards).
    pub backflip: Vec2Fx,
    /// Back-jump velocity (x along facing).
    pub back_jump: Vec2Fx,
    /// A second `JUMP` press within this many ticks of a jump turns it into a backflip.
    pub double_tap_ticks: u16,
    /// Drops shorter than this are free, px.
    pub fall_threshold_px: Fx,
    /// HP per px beyond the threshold (`scheme.fall_damage_scale`).
    pub fall_damage_scale: Fx,
    /// Maximum fall damage, HP.
    pub fall_damage_cap: Fx,
    /// Fraction of the into-surface speed reflected off walls and ceilings while airborne.
    pub wall_restitution: Fx,
}

impl Default for MovementParams {
    fn default() -> Self {
        let r = Fx::from_ratio;
        MovementParams {
            radius: Fx::from_int(5),
            walk_speed: r(3, 4),
            fine_walk_speed: r(1, 4),
            max_step_px: 7,
            gravity: r(3, 25), // 0.12 px/tick² ≈ 430 px/s²
            max_speed: Fx::from_int(12),
            jump: Vec2Fx::new(r(8, 5), r(-13, 5)), // ~28 px high, ~70 px long
            backflip: Vec2Fx::new(r(-3, 5), Fx::from_int(-4)), // ~66 px high
            back_jump: Vec2Fx::new(r(-6, 5), r(-16, 5)),
            double_tap_ticks: 12,
            fall_threshold_px: Fx::from_int(72),
            fall_damage_scale: r(1, 4),
            fall_damage_cap: Fx::from_int(30),
            wall_restitution: r(1, 4),
        }
    }
}

/// Which movement model drives a worm (§4.4: movement tools are modes, not weapon hacks).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MovementMode {
    /// Standing or walking on the ground.
    Walk,
    /// Ballistic: falling, jumping, knocked back.
    #[default]
    Air,
    /// Ninja rope (Phase 3, #30). Behaves as `Air` until then.
    Rope,
    /// Jetpack (Phase 3, #30). Behaves as `Air` until then.
    Jetpack,
    /// Parachute (Phase 3, #30). Behaves as `Air` until then.
    Parachute,
    /// Dead: no longer simulated.
    Dead,
}

/// Facing direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Facing {
    /// −x.
    Left,
    /// +x.
    #[default]
    Right,
}

impl Facing {
    /// `-1` or `+1`.
    pub fn sign(self) -> i32 {
        match self {
            Facing::Left => -1,
            Facing::Right => 1,
        }
    }
}

/// Per-tick control intent for one worm, derived from button state and its previous tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Intent {
    /// Walk direction: −1, 0 or +1 (both arrows held cancel out).
    pub dir: i32,
    /// Careful step.
    pub fine: bool,
    /// `JUMP` was pressed this tick (edge).
    pub jump: bool,
    /// `BACK_JUMP` was pressed this tick (edge).
    pub back_jump: bool,
}

impl Intent {
    /// Intent from this tick's and last tick's held buttons.
    pub fn from_buttons(now: Buttons, prev: Buttons) -> Intent {
        let pressed = now & !prev;
        Intent {
            dir: now.contains(Buttons::RIGHT) as i32 - now.contains(Buttons::LEFT) as i32,
            fine: now.contains(Buttons::FINE),
            jump: pressed.contains(Buttons::JUMP),
            back_jump: pressed.contains(Buttons::BACK_JUMP),
        }
    }
}

/// Movement state of a worm (embedded in [`crate::entities::Worm`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Motion {
    /// Current mode.
    pub mode: MovementMode,
    /// Facing direction.
    pub facing: Facing,
    /// Sub-pixel walk progress, `[0, 1)` px.
    pub walk_accum: Fx,
    /// Highest point (smallest y) since leaving the ground, for fall damage.
    pub peak_y: Fx,
    /// Ticks since the current jump started (saturating); backflip window.
    pub jump_age: u16,
    /// The current airtime began with a forward jump that may still become a backflip.
    pub can_backflip: bool,
}

fn disk_free(t: &Terrain, c: Vec2Fx, r: Fx) -> bool {
    !t.circle_overlaps(c, r)
}

fn grounded(t: &Terrain, c: Vec2Fx, r: Fx) -> bool {
    !disk_free(t, c + Vec2Fx::new(Fx::ZERO, Fx::ONE), r)
}

/// Outcome of trying to walk one pixel.
enum Step {
    Moved,
    Blocked,
    WalkedOff,
}

fn walk_pixel(t: &Terrain, pos: &mut Vec2Fx, dir: i32, p: &MovementParams) -> Step {
    let r = p.radius;
    let max = p.max_step_px as i32;
    let x = pos.x + Fx::from_int(dir);
    // Lowest free position at most `max` px up.
    let Some(up) = (0..=max).find(|&u| disk_free(t, Vec2Fx::new(x, pos.y - Fx::from_int(u)), r))
    else {
        return Step::Blocked;
    };
    let mut c = Vec2Fx::new(x, pos.y - Fx::from_int(up));
    // Follow the ground down at most `max` px.
    for _ in 0..max {
        if grounded(t, c, r) {
            *pos = c;
            return Step::Moved;
        }
        c.y += Fx::ONE;
    }
    if grounded(t, c, r) {
        *pos = c;
        Step::Moved
    } else {
        *pos = c;
        Step::WalkedOff
    }
}

/// Push a worm embedded in terrain (debris landed on it, terrain painted over it) up to free
/// space, at most `limit` px. Returns `true` if it is free afterwards.
fn depenetrate(t: &Terrain, pos: &mut Vec2Fx, r: Fx, limit: i32) -> bool {
    for u in 0..=limit {
        let c = Vec2Fx::new(pos.x, pos.y - Fx::from_int(u));
        if disk_free(t, c, r) {
            *pos = c;
            return true;
        }
    }
    false
}

/// Apply `amount` HP of damage; emits `Damaged` and, at zero health, `Died`.
pub fn damage(
    worm: &mut crate::entities::Worm,
    id: WormId,
    amount: Fx,
    source: DamageSource,
    events: &mut EventQueue,
) {
    if worm.motion.mode == MovementMode::Dead || amount <= Fx::ZERO {
        return;
    }
    let dealt = amount.min(worm.health);
    worm.health -= dealt;
    events.push(SimEvent::Damaged {
        worm: id,
        amount: dealt.ceil_int().clamp(0, u16::MAX as i64) as u16,
        source,
    });
    if worm.health <= Fx::ZERO {
        worm.health = Fx::ZERO;
        worm.motion.mode = MovementMode::Dead;
        worm.vel = Vec2Fx::ZERO;
        events.push(SimEvent::Died { worm: id, source });
    }
}

fn land(
    worm: &mut crate::entities::Worm,
    id: WormId,
    t: &Terrain,
    p: &MovementParams,
    events: &mut EventQueue,
) {
    // Settle onto the ground (the sweep stops just short of contact).
    let mut c = worm.pos;
    for _ in 0..2 {
        if grounded(t, c, p.radius) {
            break;
        }
        c.y += Fx::ONE;
    }
    worm.pos = c;
    worm.vel = Vec2Fx::ZERO;
    worm.motion.mode = MovementMode::Walk;
    worm.motion.walk_accum = Fx::ZERO;
    worm.motion.can_backflip = false;
    let drop = worm.pos.y - worm.motion.peak_y;
    if drop > p.fall_threshold_px {
        let dmg = ((drop - p.fall_threshold_px) * p.fall_damage_scale)
            .floor()
            .min(p.fall_damage_cap);
        damage(worm, id, dmg, DamageSource::Fall, events);
    }
}

fn launch(worm: &mut crate::entities::Worm, v: Vec2Fx, backflippable: bool) {
    let s = worm.motion.facing.sign();
    worm.vel = Vec2Fx::new(v.x * s, v.y);
    worm.motion.mode = MovementMode::Air;
    worm.motion.peak_y = worm.pos.y;
    worm.motion.jump_age = 0;
    worm.motion.can_backflip = backflippable;
}

/// Advance one worm by one tick. `intent` is `None` for worms nobody controls.
pub fn step(
    worm: &mut crate::entities::Worm,
    id: WormId,
    t: &Terrain,
    intent: Option<&Intent>,
    p: &MovementParams,
    events: &mut EventQueue,
) {
    if worm.motion.mode == MovementMode::Dead {
        return;
    }
    let r = p.radius;
    let none = Intent::default();
    let intent = intent.unwrap_or(&none);

    if !disk_free(t, worm.pos, r) && !depenetrate(t, &mut worm.pos, r, 2 * r.ceil_int() as i32 + 2)
    {
        // Buried too deep to recover this tick; stay put (terrain may open up later).
        return;
    }

    match worm.motion.mode {
        MovementMode::Walk => {
            if intent.jump {
                launch(worm, p.jump, true);
                return;
            }
            if intent.back_jump {
                launch(worm, p.back_jump, false);
                return;
            }
            if !grounded(t, worm.pos, r) {
                // Ground removed underneath (crater, debris): start falling.
                worm.motion.mode = MovementMode::Air;
                worm.motion.peak_y = worm.pos.y;
                worm.motion.can_backflip = false;
            } else if intent.dir == 0 {
                worm.motion.walk_accum = Fx::ZERO;
                return;
            } else {
                worm.motion.facing = if intent.dir < 0 {
                    Facing::Left
                } else {
                    Facing::Right
                };
                let speed = if intent.fine {
                    p.fine_walk_speed
                } else {
                    p.walk_speed
                };
                worm.motion.walk_accum += speed;
                while worm.motion.walk_accum >= Fx::ONE {
                    worm.motion.walk_accum -= Fx::ONE;
                    match walk_pixel(t, &mut worm.pos, intent.dir, p) {
                        Step::Moved => {}
                        Step::Blocked => {
                            worm.motion.walk_accum = Fx::ZERO;
                            break;
                        }
                        Step::WalkedOff => {
                            worm.motion.mode = MovementMode::Air;
                            worm.motion.peak_y = worm.pos.y;
                            worm.motion.can_backflip = false;
                            worm.vel = Vec2Fx::new(speed * intent.dir, Fx::ZERO);
                            break;
                        }
                    }
                }
                return;
            }
        }
        MovementMode::Air
        | MovementMode::Rope
        | MovementMode::Jetpack
        | MovementMode::Parachute => {
            if intent.jump && worm.motion.can_backflip && worm.motion.jump_age <= p.double_tap_ticks
            {
                launch(worm, p.backflip, false);
            }
        }
        MovementMode::Dead => return,
    }

    // --- Airborne ---
    worm.motion.jump_age = worm.motion.jump_age.saturating_add(1);
    let mut v = worm.vel + Vec2Fx::new(Fx::ZERO, p.gravity);
    let speed = v.length();
    if speed > p.max_speed {
        v *= p.max_speed / speed;
    }
    let from = worm.pos;
    match t.swept_circle(from, from + v, r) {
        None => worm.pos = from + v,
        Some(hit) => {
            worm.pos = hit.pos;
            let n = hit.normal.map(|n| n.vec);
            // Up-facing enough to stand on (normal within 60° of straight up; y is down).
            let floor = n.is_some_and(|n| n.y <= -Fx::HALF);
            let stuck = (worm.pos - from).length() < Fx::from_ratio(1, 16)
                && v.y >= Fx::ZERO
                && grounded(t, worm.pos, r);
            if floor || stuck {
                worm.motion.peak_y = worm.motion.peak_y.min(worm.pos.y);
                land(worm, id, t, p, events);
                return;
            }
            if let Some(n) = n {
                let vn = v.dot(n);
                if vn < Fx::ZERO {
                    v -= n * (vn * (Fx::ONE + p.wall_restitution));
                }
            }
        }
    }
    worm.vel = v;
    worm.motion.peak_y = worm.motion.peak_y.min(worm.pos.y);

    // Drowning / leaving the world.
    let out = worm.pos.y >= t.water_level
        || worm.pos.y > Fx::from_int(t.height() as i32) + r * 2
        || worm.pos.x < -(r * 8)
        || worm.pos.x > Fx::from_int(t.width() as i32) + r * 8;
    if out {
        events.push(SimEvent::Splash {
            pos: worm.pos,
            strength: Fx::ONE,
        });
        let hp = worm.health;
        damage(worm, id, hp, DamageSource::Drown, events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::Worm;
    use tt_proto::TeamId;
    use tt_terrain::{materials as m, MaterialTable};

    /// Flat floor at y = 100 with a 6-px step at x = 60 and a 20-px wall at x = 120.
    fn level() -> Terrain {
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            let top = if (120..126).contains(&x) {
                80
            } else if x >= 60 {
                94
            } else {
                100
            };
            for y in top..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        t
    }

    fn wid(index: u32) -> WormId {
        WormId(tt_proto::EntityId {
            index,
            generation: 0,
        })
    }

    fn worm_at(x: i32, feet_y: i32) -> Worm {
        let p = MovementParams::default();
        Worm::new(
            TeamId(0),
            Vec2Fx::new(Fx::from_int(x), Fx::from_int(feet_y) - p.radius),
            Fx::from_int(100),
        )
    }

    fn run(w: &mut Worm, t: &Terrain, ticks: u32, f: impl Fn(u32) -> Buttons) -> EventQueue {
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let mut prev = Buttons::empty();
        for i in 0..ticks {
            let now = f(i);
            let intent = Intent::from_buttons(now, prev);
            step(w, wid(0), t, Some(&intent), &p, &mut ev);
            prev = now;
        }
        ev
    }

    #[test]
    fn spawned_worm_falls_and_lands_without_damage() {
        let t = level();
        let mut w = worm_at(30, 90);
        let ev = run(&mut w, &t, 60, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert_eq!(w.health, Fx::from_int(100));
        assert!(ev.is_empty());
        assert!(grounded(&t, w.pos, MovementParams::default().radius));
    }

    #[test]
    fn walks_up_a_step_but_not_a_wall() {
        let t = level();
        let mut w = worm_at(40, 100);
        run(&mut w, &t, 10, |_| Buttons::empty());
        run(&mut w, &t, 200, |_| Buttons::RIGHT);
        // Climbed the 6-px step at x = 60, stopped at the 14-px wall at x = 120.
        assert!(
            w.pos.x > Fx::from_int(100) && w.pos.x < Fx::from_int(120),
            "{:?}",
            w.pos
        );
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert_eq!(w.motion.facing, Facing::Right);
    }

    #[test]
    fn fine_walk_is_slower() {
        let t = level();
        let (mut a, mut b) = (worm_at(20, 100), worm_at(20, 100));
        run(&mut a, &t, 40, |i| {
            if i >= 10 {
                Buttons::RIGHT
            } else {
                Buttons::empty()
            }
        });
        run(&mut b, &t, 40, |i| {
            if i >= 10 {
                Buttons::RIGHT | Buttons::FINE
            } else {
                Buttons::empty()
            }
        });
        assert!(a.pos.x > b.pos.x && b.pos.x > Fx::from_int(20));
    }

    #[test]
    fn jump_goes_forward_and_backflip_goes_back_and_higher() {
        let t = level();
        let settle = |w: &mut Worm| {
            run(w, &t, 10, |_| Buttons::empty());
        };
        let mut j = worm_at(30, 100);
        settle(&mut j);
        let x0 = j.pos.x;
        let mut peak_j = j.pos.y;
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let mut prev = Buttons::empty();
        for i in 0..80 {
            let now = if i == 0 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            };
            step(
                &mut j,
                wid(0),
                &t,
                Some(&Intent::from_buttons(now, prev)),
                &p,
                &mut ev,
            );
            prev = now;
            peak_j = peak_j.min(j.pos.y);
        }
        assert!(j.pos.x > x0 + Fx::from_int(40), "jump travels forward");
        assert_eq!(j.motion.mode, MovementMode::Walk);

        let mut b = worm_at(150, 94);
        settle(&mut b);
        let x0 = b.pos.x;
        let mut peak_b = b.pos.y;
        let mut prev = Buttons::empty();
        for i in 0..120 {
            // Jump, release, jump again within the double-tap window.
            let now = if i == 0 || i == 4 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            };
            step(
                &mut b,
                wid(1),
                &t,
                Some(&Intent::from_buttons(now, prev)),
                &p,
                &mut ev,
            );
            prev = now;
            peak_b = peak_b.min(b.pos.y);
        }
        assert!(b.pos.x < x0, "backflip travels backwards");
        assert!(peak_b < peak_j - Fx::from_int(20), "backflip is higher");
    }

    #[test]
    fn long_falls_hurt_and_are_capped() {
        let t = level();
        let p = MovementParams::default();
        let mut w = worm_at(30, 0); // ~100 px above the floor
        let ev = run(&mut w, &t, 120, |_| Buttons::empty());
        let drop = 100;
        let want = ((drop - 72) as i64 / 4).min(30);
        assert_eq!(w.health, Fx::from_int(100 - want as i32), "{:?}", w.health);
        let dmg: Vec<_> = ev.clone().drain().collect();
        assert!(matches!(
            dmg[0],
            SimEvent::Damaged {
                source: DamageSource::Fall,
                ..
            }
        ));
        let _ = p;
    }

    #[test]
    fn walking_off_a_cliff_falls_and_water_drowns() {
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..100 {
            for y in 100..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(200);
        t.finish_tick();
        let mut w = worm_at(80, 100);
        let ev = run(&mut w, &t, 400, |_| Buttons::RIGHT);
        assert_eq!(w.motion.mode, MovementMode::Dead);
        assert_eq!(w.health, Fx::ZERO);
        let evs: Vec<_> = ev.clone().drain().collect();
        assert!(evs.iter().any(|e| matches!(
            e,
            SimEvent::Died {
                source: DamageSource::Drown,
                ..
            }
        )));
    }

    #[test]
    fn crater_under_a_standing_worm_drops_it() {
        let mut t = level();
        let mut w = worm_at(30, 100);
        run(&mut w, &t, 10, |_| Buttons::empty());
        let y0 = w.pos.y;
        t.carve_circle(tt_proto::IVec2::new(30, 100), 20);
        t.finish_tick();
        run(&mut w, &t, 60, |_| Buttons::empty());
        assert!(w.pos.y > y0 + Fx::from_int(10));
        assert_eq!(w.motion.mode, MovementMode::Walk);
    }

    #[test]
    fn buried_worm_is_pushed_out() {
        let t = level();
        let mut w = worm_at(30, 104); // feet 4 px into the ground
        run(&mut w, &t, 5, |_| Buttons::empty());
        assert!(disk_free(&t, w.pos, MovementParams::default().radius));
    }
}
