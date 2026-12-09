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
//! - **Jump** works as in Worms (#477). `JUMP` crouches for `jump_windup_ticks`, then the
//!   worm leaps forward on a parabola (`jump`). `JUMP` again during the crouch leaps straight
//!   up instead (`high_jump`), and ←/→ steer that leap a little (`air_steer` up to
//!   `air_steer_max`). During the crouch ←/→ only turn the worm. Back-jump (`BACK_JUMP`) is
//!   immediate. All are fixed velocities.
//! - **Movement tools** (§7.3, #112) are modes entered through [`enter_tool`], with their
//!   parameters in [`Tool`] on the worm:
//!   - **Rope**: the worm swings on a fixed-length line to an anchor. ←/→ push the swing,
//!     ↑/↓ climb, and Jump releases with momentum. The line does not wrap around terrain.
//!   - **Bungee**: armed on use. When the worm next leaves the ground, an elastic cord of
//!     `rest` length from that point catches it (Rope mode, elastic). Jump releases.
//!   - **Jetpack**: ↑ thrusts up and ←/→ sideways, burning one fuel tick per thrusting tick.
//!     Jump, landing or an empty tank ends it.
//!   - **Parachute**: descent is capped, ←/→ drift, and landing is free. Jump closes it.
//!
//!   None of them take fall damage while active (the fall is measured from where they end).
//!   A worm on a rope or jetpack that loses control (turn end) drops into Air.
//!
//! Everything is integer/fixed-point and iterates in a fixed order.

use crate::world::EventQueue;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Buttons, DamageSource, SimEvent, WormId};
use tt_terrain::Terrain;

/// How long before landing a `JUMP` press still counts, ticks (#481).
pub const JUMP_BUFFER_TICKS: u8 = 8;
/// How long after walking off a ledge a `JUMP` still leaps, ticks (#488): "coyote time".
pub const COYOTE_TICKS: u8 = 6;
/// Ticks over which walking eases from careful-step speed up to full speed (#488): a tap
/// nudges a pixel or two, a hold walks.
pub const WALK_RAMP_TICKS: u16 = 8;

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
    /// High (vertical) jump velocity, from a second `JUMP` during the crouch.
    pub high_jump: Vec2Fx,
    /// Back-jump velocity (x along facing).
    pub back_jump: Vec2Fx,
    /// The crouch before a jump, ticks: a second `JUMP` within it makes a high jump.
    pub jump_windup_ticks: u16,
    /// Sideways acceleration ←/→ give a high jump, px/tick².
    pub air_steer: Fx,
    /// Fastest a high jump is steered sideways, px/tick.
    pub air_steer_max: Fx,
    /// Landings slower than this into the ground are free, px/tick (#574).
    pub fall_safe_speed: Fx,
    /// HP per px/tick of landing speed beyond [`MovementParams::fall_safe_speed`]
    /// (× `physics.fallDamageScale`).
    pub fall_damage_scale: Fx,
    /// Maximum fall damage, HP.
    pub fall_damage_cap: Fx,
    /// Fraction of the into-surface speed reflected off walls and ceilings while airborne.
    pub wall_restitution: Fx,
    /// `misc.antiSink` (#523): a mole that falls into the sea is put back on the nearest land
    /// instead of drowning ([`ANTI_SINK_REACH`]). Leaving the map still kills.
    pub anti_sink: bool,
    /// `misc.moleCollision` (#573): moles bump into each other ([`collide`]).
    pub collide: bool,
    /// `physics.knockbackScale` (#574): every blast and push throws this much harder.
    pub knockback_scale: Fx,
}

impl MovementParams {
    /// The tallest drop that lands under [`MovementParams::fall_safe_speed`] at this
    /// gravity, px: what walking off a ledge may risk without hurting (the AI's
    /// `safe_walk`). A fall from rest reaches `v` after `v² / 2g`.
    pub fn safe_drop_px(&self) -> Fx {
        if self.gravity <= Fx::ZERO {
            return Fx::from_int(4096);
        }
        self.fall_safe_speed * self.fall_safe_speed / (self.gravity * 2)
    }

    /// Fall damage for landing at `into` px/tick into the ground (#574): nothing up to
    /// [`MovementParams::fall_safe_speed`], then [`MovementParams::fall_damage_scale`] HP
    /// per px/tick beyond it, capped at [`MovementParams::fall_damage_cap`].
    pub fn fall_damage(&self, into: Fx) -> Fx {
        if into <= self.fall_safe_speed {
            return Fx::ZERO;
        }
        ((into - self.fall_safe_speed) * self.fall_damage_scale)
            .floor()
            .min(self.fall_damage_cap)
    }
}

/// How far either side anti-sink looks for land to put a sinking mole on, px (#523).
pub const ANTI_SINK_REACH: i32 = 1024;

/// Landing speed a mole takes no damage from, px/tick (#561, #574): what a 150 px drop
/// reaches under standard gravity (about twice the high jump, so jumps and hops down a step
/// never hurt). Damage goes by the speed into the ground, not the height, so a fall under low
/// gravity is gentler and a slam off a fast rope swing hurts.
pub const FALL_SAFE_SPEED: Fx = Fx::from_int(6);

impl Default for MovementParams {
    fn default() -> Self {
        let r = Fx::from_ratio;
        MovementParams {
            radius: Fx::from_int(5),
            walk_speed: r(9, 10),
            fine_walk_speed: r(1, 4),
            max_step_px: 7,
            gravity: r(3, 25), // 0.12 px/tick² ≈ 430 px/s²
            max_speed: Fx::from_int(12),
            jump: Vec2Fx::new(r(7, 4), r(-31, 10)), // ~40 px high, ~90 px long
            high_jump: Vec2Fx::new(Fx::ZERO, r(-41, 10)), // ~70 px high
            back_jump: Vec2Fx::new(r(-6, 5), r(-16, 5)),
            jump_windup_ticks: 27, // 0.45 s
            air_steer: r(1, 20),
            air_steer_max: r(1, 2),
            // About twice the high jump (#561): jumps and hops never hurt, even down a step a
            // couple of moles tall; a drop of a third of the screen does. 12 HP per px/tick
            // beyond (#574): a 200 px drop costs about 11 HP, 300 px hits the cap.
            fall_safe_speed: FALL_SAFE_SPEED,
            fall_damage_scale: Fx::from_int(12),
            fall_damage_cap: Fx::from_int(30),
            wall_restitution: r(1, 4),
            anti_sink: false,
            collide: true,
            knockback_scale: Fx::ONE,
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
    /// On a grappling rope or bungee cord ([`Tool::Rope`]).
    Rope,
    /// Flying a jetpack ([`Tool::Jetpack`]).
    Jetpack,
    /// Under a parachute ([`Tool::Parachute`]).
    Parachute,
    /// Inside a vehicle (`tt_sim::vehicles`): moved by it, shielded by it.
    Riding,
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
    /// `UP` held (rope climb, jetpack thrust).
    pub up: bool,
    /// `DOWN` held (rope descend).
    pub down: bool,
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
            up: now.contains(Buttons::UP),
            down: now.contains(Buttons::DOWN),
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
    /// Crouching before a jump: ticks left until it leaps (0 = not crouching).
    pub windup: u16,
    /// The current airtime is a high jump, steerable with ←/→.
    pub steer: bool,
    /// Ticks left in which landing starts a jump: `JUMP` pressed just before touching down
    /// still counts.
    pub jump_buffer: u8,
    /// Ticks ↑/↓ have been held while aiming (aim speeds up as it's held).
    pub aim_hold: u16,
    /// Ticks it has walked in one direction without stopping (walking eases in, #488).
    pub walk_ticks: u16,
    /// Ticks left in which a Jump still leaps after walking off a ledge (#488).
    pub coyote: u8,
    /// Knocked about by a blast (#487): it bounces and slides instead of landing on the
    /// spot, until it comes to rest on gentle ground.
    pub flung: Fling,
    /// Ground contacts while flung (a cap on sliding).
    pub skid: u16,
    /// Active movement tool's state.
    pub tool: Tool,
    /// Bungee armed: cord rest length, px (attaches when the worm next leaves the ground).
    pub bungee: Option<Fx>,
}

/// How a blast left a worm (#487).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fling {
    /// Not flung: it lands where it touches down.
    #[default]
    No,
    /// Flung and not yet back on the ground: that first touch costs no fall damage (as in
    /// Worms Armageddon, so a blast overhead isn't counted twice).
    Fresh,
    /// Flung and has touched down: bouncing or sliding to rest.
    Touched,
}

/// Bounce off the ground when hitting it faster than this, px/tick (into the surface).
pub const BOUNCE_MIN: Fx = Fx::ONE;
/// How much of the speed into the ground a flung worm bounces back with.
pub const RESTITUTION: Fx = Fx::from_raw((3i64 << 32) / 10);
/// Speed lost to friction per tick of sliding, as a fraction.
pub const SLIDE_FRICTION: Fx = Fx::from_raw((1i64 << 32) / 10);
/// A sliding worm slower than this on gentle ground stops, px/tick.
pub const SLIDE_STOP: Fx = Fx::from_raw((2i64 << 32) / 5);
/// Ground no steeper than this stops a slow slide (normal's −y, ≈ 20°): on anything
/// steeper a flung worm keeps sliding down, as in Worms.
const GENTLE: Fx = Fx::from_raw((94i64 << 32) / 100);
/// Ground contacts after which a slide stops wherever it is.
const SKID_MAX: u16 = 360;

/// Knock `worm` by `kick` (a blast, a blow, a quake): it leaves the ground and, until it
/// comes to rest, bounces and slides (#487).
pub fn knock(worm: &mut crate::entities::Worm, kick: Vec2Fx) {
    if kick == Vec2Fx::ZERO {
        return;
    }
    worm.vel += kick;
    match worm.motion.mode {
        MovementMode::Walk => {
            worm.motion.mode = MovementMode::Air;
            worm.motion.peak_y = worm.pos.y;
            worm.motion.flung = Fling::Fresh;
            worm.motion.skid = 0;
        }
        // Already flying: a new blast resets the free first touch.
        MovementMode::Air => {
            worm.motion.flung = Fling::Fresh;
            worm.motion.peak_y = worm.motion.peak_y.max(worm.pos.y);
            worm.motion.skid = 0;
        }
        _ => {}
    }
    worm.motion.steer = false;
    worm.motion.windup = 0;
}

/// Slowest swing that knocks another worm away, px/tick.
const BUMP_MIN_SPEED: Fx = Fx::from_raw(3i64 << 31); // 1.5
/// Share of the swing speed passed to the worm knocked away.
const BUMP_TRANSFER: Fx = Fx::from_raw((4i64 << 32) / 5); // 0.8
/// Share of its speed the swinger keeps after a knock.
const BUMP_KEEP: Fx = Fx::from_raw((2i64 << 32) / 5); // 0.4

/// Rope knocking (#489), as in Worms: the turn's worm, swinging on a rope, sends any worm it
/// runs into flying (no damage; the landing may hurt), and loses most of its own speed.
pub(crate) fn rope_knock(world: &mut crate::world::World) {
    let Some(me) = world.turn.worm else {
        return;
    };
    let Some(w) = world.worms.get(me) else {
        return;
    };
    if w.motion.mode != MovementMode::Rope || w.vel.length() < BUMP_MIN_SPEED {
        return;
    }
    let (pos, vel) = (w.pos, w.vel);
    let reach = world.rules.movement.radius * 2;
    let hit: Vec<WormId> = world
        .worms
        .iter()
        .filter(|(id, o)| {
            *id != me
                && o.is_present()
                && o.motion.mode != MovementMode::Riding
                && (o.pos - pos).length() <= reach
                && (o.pos - pos).dot(vel) > Fx::ZERO // swinging into it, not away
        })
        .map(|(id, _)| id)
        .collect();
    if hit.is_empty() {
        return;
    }
    let speed = vel.length();
    // Thrown along the swing and a little up, so it leaves the ground.
    let kick = vel * BUMP_TRANSFER + Vec2Fx::new(Fx::ZERO, -Fx::ONE);
    for id in hit {
        if let Some(o) = world.worms.get_mut(id) {
            let at = (o.pos + pos) / 2;
            knock(o, kick);
            world.events.push(SimEvent::Bumped {
                worm: id,
                pos: at,
                speed,
            });
        }
    }
    if let Some(w) = world.worms.get_mut(me) {
        w.vel *= BUMP_KEEP;
    }
}

/// Speed at which a mole thrown into another knocks it (#573), px/tick.
const COLLIDE_KNOCK_SPEED: Fx = Fx::from_raw(5i64 << 31); // 2.5
/// Share of a thrown mole's velocity handed to the one it hits (#573).
const COLLIDE_TRANSFER: Fx = Fx::from_raw(1i64 << 31); // 0.5
/// How much of its into-contact speed a mole keeps bouncing off another (#573).
const COLLIDE_RESTITUTION: Fx = Fx::from_raw((3i64 << 32) / 10); // 0.3

/// Moles bump into each other (#573, `misc.moleCollision`), after every mole has moved.
/// `before` is each mole's position at the start of the tick.
///
/// Pairs are visited in worm index order. For two overlapping moles that have come
/// closer this tick:
/// - Both on the ground: whichever moved is put back where it was, so a mole can't walk
///   through another (nor shove it).
/// - One or both in the air: the airborne ones are pushed apart along the line between
///   them, never straight up, so a mole landing on another's head slides off it rather
///   than resting there; the into-contact part of their velocity bounces back at
///   [`COLLIDE_RESTITUTION`]. One that came in at [`COLLIDE_KNOCK_SPEED`] or more knocks
///   a grounded one ([`SimEvent::Bumped`]). A push that would bury it in terrain is undone.
///
/// Moles on a rope, riding, dead or out of the world take no part.
pub(crate) fn collide(world: &mut crate::world::World, before: &[(WormId, Vec2Fx)]) {
    let p = &world.rules.movement;
    if !p.collide {
        return;
    }
    let r = p.radius;
    let min = r * 2;
    let ids: Vec<WormId> = world
        .worms
        .iter()
        .filter(|(_, w)| {
            w.is_present()
                && !matches!(
                    w.motion.mode,
                    MovementMode::Rope | MovementMode::Riding | MovementMode::Dead
                )
        })
        .map(|(id, _)| id)
        .collect();
    let was = |id: WormId| before.iter().find(|(i, _)| *i == id).map(|(_, p)| *p);
    for i in 0..ids.len() {
        for j in i + 1..ids.len() {
            let (ia, ib) = (ids[i], ids[j]);
            let (Some(a), Some(b)) = (world.worms.get(ia), world.worms.get(ib)) else {
                continue;
            };
            let d = b.pos - a.pos;
            let dist = d.length();
            if dist >= min {
                continue;
            }
            let (pa, pb) = (was(ia).unwrap_or(a.pos), was(ib).unwrap_or(b.pos));
            // Already this close before: don't fight an overlap nobody is deepening (two
            // moles dropped into one pit), only one that is.
            if dist >= (pb - pa).length() {
                continue;
            }
            let air_a = a.motion.mode != MovementMode::Walk;
            let air_b = b.motion.mode != MovementMode::Walk;
            if !air_a && !air_b {
                for (id, prev) in [(ia, pa), (ib, pb)] {
                    if let Some(w) = world.worms.get_mut(id) {
                        if w.pos != prev {
                            w.pos = prev;
                            w.motion.walk_ticks = 0;
                        }
                    }
                }
                continue;
            }
            // The normal from a to b, tilted off the vertical so stacks slide apart.
            let mut n = if dist > Fx::ZERO {
                d / dist
            } else {
                Vec2Fx::new(Fx::ONE, Fx::ZERO)
            };
            let half = Fx::from_ratio(1, 2);
            if n.x.abs() < half {
                // Straight above: the later mole (b) goes to +x.
                let sx = if n.x >= Fx::ZERO { Fx::ONE } else { -Fx::ONE };
                n = Vec2Fx::new(sx * half, n.y.signum() * Fx::from_ratio(87, 100));
            }
            let overlap = min - dist;
            let (va, vb) = (a.vel, b.vel);
            let share = if air_a && air_b { half } else { Fx::ONE };
            let t = &world.terrain;
            for (id, prev, sign, air) in [(ia, pa, -Fx::ONE, air_a), (ib, pb, Fx::ONE, air_b)] {
                if !air {
                    continue;
                }
                let Some(w) = world.worms.get_mut(id) else {
                    continue;
                };
                let out = n * sign; // away from the other mole
                let moved = w.pos + out * (overlap * share);
                w.pos = if disk_free(t, moved, r) { moved } else { prev };
                let into = w.vel.dot(out);
                if into < Fx::ZERO {
                    w.vel -= out * (into * (Fx::ONE + COLLIDE_RESTITUTION));
                }
            }
            // A mole thrown into a standing one knocks it.
            for (hit, hit_air, from_v, toward) in
                [(ib, air_b, va, n), (ia, air_a, vb, n * -Fx::ONE)]
            {
                let speed = from_v.dot(toward);
                if hit_air || speed < COLLIDE_KNOCK_SPEED {
                    continue;
                }
                if let Some(o) = world.worms.get_mut(hit) {
                    let at = o.pos - toward * r;
                    knock(
                        o,
                        from_v * COLLIDE_TRANSFER + Vec2Fx::new(Fx::ZERO, -Fx::ONE),
                    );
                    world.events.push(SimEvent::Bumped {
                        worm: hit,
                        pos: at,
                        speed,
                    });
                }
            }
        }
    }
}

/// A movement tool in use (§7.3). Parameters are copied from the weapon when it is used.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tool {
    /// None.
    #[default]
    None,
    /// Rope or bungee cord to `anchor`.
    Rope {
        /// Fixed point, px.
        anchor: Vec2Fx,
        /// Current line length, px.
        length: Fx,
        /// Longest it may be climbed out to, px.
        max: Fx,
        /// Climb speed, px/tick (0 for a bungee).
        climb: Fx,
        /// Elastic (bungee): stretches instead of stopping hard.
        elastic: bool,
        /// Earlier pivots, oldest first, where the line wraps round terrain (#489). The free
        /// part of the line runs from `anchor` (the newest pivot) to the worm.
        bends: Vec<Bend>,
    },
    /// Jetpack.
    Jetpack {
        /// Thrust ticks left.
        fuel: u32,
        /// Upward acceleration, px/tick².
        thrust: Fx,
    },
    /// Parachute.
    Parachute {
        /// Maximum descent, px/tick.
        fall: Fx,
    },
}

/// A corner the rope is wrapped round (#489).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Bend {
    /// The pivot before this one, px.
    pub at: Vec2Fx,
    /// Which way the line turned at the newer pivot (sign of the cross product); it unwraps
    /// when the worm swings back past the straight line.
    pub side: i8,
}

/// Shortest rope, px.
pub const ROPE_MIN: Fx = Fx::from_int(8);
/// Swing push from ←/→ on a rope, px/tick².
const ROPE_SWING: Fx = Fx::from_raw(1 << 28); // 0.0625
/// Most a tick's climb may speed a swing up (angular momentum, #499).
const ROPE_CLIMB_GAIN_MAX: Fx = Fx::from_raw((11i64 << 32) / 10); // 1.1

/// The push ←/→ (`dir`) give a worm on a rope at `r` from its pivot (#499): along the
/// swing, strongest at the bottom of the arc (1.3× [`ROPE_SWING`]) and weak with the line
/// level (0.4×). Pressing the way the worm already swings adds to it every pass, like
/// pumping a playground swing; holding one way only leans the rope, since what it adds
/// going one way it takes back coming back.
fn pump(r: Vec2Fx, dir: i32) -> Vec2Fx {
    let rl = r.length();
    if rl.is_zero() {
        return Vec2Fx::new(ROPE_SWING * dir, Fx::ZERO);
    }
    let u = r / rl;
    // The tangent, turned to point the way pressed.
    let mut t = Vec2Fx::new(-u.y, u.x);
    if (t.x < Fx::ZERO) != (dir < 0) {
        t = -t;
    }
    let below = u.y.max(Fx::ZERO); // 1 hanging straight down, 0 level or above
    let reach = Fx::from_ratio(2, 5) + below * Fx::from_ratio(9, 10);
    t * (ROPE_SWING * reach)
}

/// Bungee stiffness: acceleration per px of stretch, 1/tick².
const BUNGEE_K: Fx = Fx::from_raw(1 << 27); // 0.03125
/// Jetpack sideways thrust, px/tick² (#340: enough to cross a gap while climbing).
const JET_SIDE: Fx = Fx::from_raw(257_698_038); // ≈ 0.06
/// Jetpack top sideways speed, px/tick. Each axis is capped on its own, so climbing never
/// starves steering (#340).
const JET_MAX_X: Fx = Fx::from_raw(5 << 31); // 2.5
/// Jetpack top climb speed, px/tick.
const JET_MAX_UP: Fx = Fx::from_int(3);
/// Jetpack top fall speed, px/tick.
const JET_MAX_DOWN: Fx = Fx::from_int(4);
/// Parachute sideways drift, px/tick.
const CHUTE_DRIFT: Fx = Fx::from_raw(5 << 29); // 0.625

/// What using a movement tool does to a worm (called by firing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolUse {
    /// Shoot a rope from the worm along `dir`; `max`/`climb` from the weapon.
    Rope {
        /// Where the rope caught (from a terrain raycast), or `None` for a miss.
        anchor: Option<Vec2Fx>,
        /// Longest rope, px.
        max: Fx,
        /// Climb speed, px/tick.
        climb: Fx,
    },
    /// Arm a bungee cord of this rest length.
    Bungee(Fx),
    /// Light a jetpack.
    Jetpack {
        /// Fuel ticks.
        fuel: u32,
        /// Thrust, px/tick².
        thrust: Fx,
    },
    /// Open a parachute.
    Parachute(Fx),
}

/// Put `worm` into a movement tool's mode. Returns `false` when the tool can't engage (a
/// rope that hit nothing, a parachute on the ground), so the caller spends nothing.
pub fn enter_tool(worm: &mut crate::entities::Worm, tool: ToolUse) -> bool {
    let m = &mut worm.motion;
    match tool {
        ToolUse::Rope { anchor: None, .. } => false, // missed: nothing to hang on
        ToolUse::Rope {
            anchor: Some(anchor),
            max,
            climb,
        } => {
            let length = (worm.pos - anchor).length().clamp(ROPE_MIN, max);
            m.tool = Tool::Rope {
                anchor,
                length,
                max,
                climb,
                elastic: false,
                bends: Vec::new(),
            };
            m.mode = MovementMode::Rope;
            m.peak_y = worm.pos.y;
            true
        }
        ToolUse::Bungee(rest) => {
            m.bungee = Some(rest);
            true
        }
        // Already lit: nothing to do, and nothing spent.
        ToolUse::Jetpack { .. } if matches!(m.tool, Tool::Jetpack { .. }) => false,
        // Lit on the ground it is parked: ↑ takes off (#340). In the air it flies at once.
        ToolUse::Jetpack { fuel, thrust } => {
            m.tool = Tool::Jetpack { fuel, thrust };
            if m.mode != MovementMode::Walk {
                m.mode = MovementMode::Jetpack;
            }
            m.peak_y = worm.pos.y;
            true
        }
        // A parachute opens only in the air.
        ToolUse::Parachute(fall) if m.mode != MovementMode::Walk => {
            m.tool = Tool::Parachute { fall };
            m.mode = MovementMode::Parachute;
            m.peak_y = worm.pos.y;
            true
        }
        ToolUse::Parachute(_) => false,
    }
}

/// Leave any tool mode into plain Air (fall damage counts from here).
fn drop_tool(worm: &mut crate::entities::Worm) {
    worm.motion.tool = Tool::None;
    worm.motion.mode = MovementMode::Air;
    worm.motion.peak_y = worm.pos.y;
    worm.motion.steer = false;
}

/// Leaving the ground: an armed bungee attaches here; otherwise plain Air.
fn leave_ground(worm: &mut crate::entities::Worm) {
    worm.motion.peak_y = worm.pos.y;
    worm.motion.steer = false;
    worm.motion.windup = 0;
    match worm.motion.bungee.take() {
        Some(rest) => {
            worm.motion.tool = Tool::Rope {
                anchor: worm.pos,
                length: rest,
                max: rest,
                climb: Fx::ZERO,
                elastic: true,
                bends: Vec::new(),
            };
            worm.motion.mode = MovementMode::Rope;
        }
        // A parked jetpack flies on when the ground goes (#340).
        None if matches!(worm.motion.tool, Tool::Jetpack { .. }) => {
            worm.motion.mode = MovementMode::Jetpack;
        }
        None => worm.motion.mode = MovementMode::Air,
    }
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
    // No room straight up (pushed into a wall under an overhang): the nearest free spot
    // sideways, diagonally or below, in a fixed order. Without this the worm stays inside
    // the wall, airborne, forever (#181).
    for u in 1..=limit {
        let u = Fx::from_int(u);
        let z = Fx::ZERO;
        for (dx, dy) in [(-u, z), (u, z), (-u, -u), (u, -u), (-u, u), (u, u), (z, u)] {
            let c = Vec2Fx::new(pos.x + dx, pos.y + dy);
            if disk_free(t, c, r) {
                *pos = c;
                return true;
            }
        }
    }
    false
}

/// Apply `amount` HP of damage; emits `Damaged` and, at zero health, `Died`. A team shield
/// (#363) scales damage from weapons, falls and the environment, but not drowning, sudden
/// death or poison.
pub fn damage(
    worm: &mut crate::entities::Worm,
    id: WormId,
    amount: Fx,
    source: DamageSource,
    events: &mut EventQueue,
) {
    let shielded = worm.shield_turns > 0
        && matches!(
            source,
            DamageSource::Weapon { .. }
                | DamageSource::Fall
                | DamageSource::Environment
                | DamageSource::Crush
        );
    let amount = if shielded {
        amount * worm.shield_factor
    } else {
        amount
    };
    let defer = worm.defer_death;
    hurt(worm, id, amount, source, events, defer);
}

/// The worm gives its life (self-destruct): all of its health, whatever shields it.
pub fn sacrifice(
    worm: &mut crate::entities::Worm,
    id: WormId,
    source: DamageSource,
    events: &mut EventQueue,
) {
    let hp = worm.health;
    hurt(worm, id, hp, source, events, false);
}

/// The mole dies now: `Died`, and it stops where it is.
pub fn die(
    worm: &mut crate::entities::Worm,
    id: WormId,
    source: DamageSource,
    events: &mut EventQueue,
) {
    worm.health = Fx::ZERO;
    worm.motion.mode = MovementMode::Dead;
    worm.motion.tool = Tool::None;
    worm.vel = Vec2Fx::ZERO;
    worm.doom = None;
    events.push(SimEvent::Died { worm: id, source });
}

/// `defer`: at zero health the mole is doomed rather than killed (#519), unless it drowned.
fn hurt(
    worm: &mut crate::entities::Worm,
    id: WormId,
    amount: Fx,
    source: DamageSource,
    events: &mut EventQueue,
    defer: bool,
) {
    // Dead worms take nothing; riders are shielded by their vehicle (§9.2).
    if matches!(worm.motion.mode, MovementMode::Dead | MovementMode::Riding) {
        return;
    }
    // A doomed mole is past hurting; only the sea (or leaving the map) ends it early, and
    // then without a blast. (Drowning deals its remaining health, which is none.)
    if worm.doom.is_some() {
        if matches!(source, DamageSource::Drown | DamageSource::OffMap) {
            die(worm, id, source, events);
        }
        return;
    }
    if amount <= Fx::ZERO {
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
        if defer && !matches!(source, DamageSource::Drown | DamageSource::OffMap) {
            // It keeps flying: a killing blow throws it like any other (#519). It lets go of
            // any rope, jetpack or parachute.
            worm.health = Fx::ZERO;
            worm.doom = Some(source);
            worm.motion.tool = Tool::None;
            if matches!(
                worm.motion.mode,
                MovementMode::Rope | MovementMode::Jetpack | MovementMode::Parachute
            ) {
                worm.motion.mode = MovementMode::Air;
                worm.motion.peak_y = worm.pos.y;
            }
        } else {
            die(worm, id, source, events);
        }
    }
}

fn land(
    worm: &mut crate::entities::Worm,
    id: WormId,
    into: Fx,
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
    // A jetpack with fuel left stays lit, parked on the ground (#340).
    let parked = worm.motion.mode == MovementMode::Jetpack;
    worm.motion.mode = MovementMode::Walk;
    worm.motion.walk_accum = Fx::ZERO;
    worm.motion.steer = false;
    // A Jump pressed just before landing crouches now.
    worm.motion.windup = if worm.motion.jump_buffer > 0 && !parked {
        p.jump_windup_ticks.max(1)
    } else {
        0
    };
    worm.motion.jump_buffer = 0;
    worm.motion.coyote = 0;
    worm.motion.walk_ticks = 0;
    if !parked {
        worm.motion.tool = Tool::None;
    }
    let fresh = worm.motion.flung == Fling::Fresh;
    worm.motion.flung = Fling::No;
    worm.motion.skid = 0;
    let dmg = if worm.fleet {
        Fx::ZERO
    } else {
        p.fall_damage(into)
    };
    if dmg > Fx::ZERO && !fresh {
        damage(worm, id, dmg, DamageSource::Fall, events);
    }
}

fn launch(worm: &mut crate::entities::Worm, v: Vec2Fx, steer: bool) {
    let s = worm.motion.facing.sign();
    worm.vel = Vec2Fx::new(v.x * s, v.y);
    if worm.motion.mode == MovementMode::Walk {
        leave_ground(worm); // an armed bungee attaches at the jump
    } else {
        worm.motion.mode = MovementMode::Air;
        worm.motion.peak_y = worm.pos.y;
    }
    worm.motion.windup = 0;
    worm.motion.steer = steer && worm.motion.mode == MovementMode::Air;
}

/// Turn to face `dir` (−1, 0 or +1; 0 keeps the facing).
fn face(worm: &mut crate::entities::Worm, dir: i32) {
    if dir != 0 {
        worm.motion.facing = if dir < 0 { Facing::Left } else { Facing::Right };
    }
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
    if matches!(worm.motion.mode, MovementMode::Dead | MovementMode::Riding) {
        return;
    }
    let r = p.radius;
    let none = Intent::default();
    let controlled = intent;
    let intent = intent.unwrap_or(&none);

    // Water and the map edge kill in every mode, grounded or buried too (§4.4): the sea
    // can rise over a standing worm, and a worm can walk down into it.
    if drown_if_out(worm, id, t, p, events) {
        return;
    }

    if !disk_free(t, worm.pos, r) && !depenetrate(t, &mut worm.pos, r, 2 * r.ceil_int() as i32 + 2)
    {
        // Buried too deep to recover this tick; stay put (terrain may open up later). It
        // is held on every side, so it stands rather than counting as airborne, which would
        // keep every turn from settling.
        worm.vel = Vec2Fx::ZERO;
        if worm.motion.mode == MovementMode::Air {
            worm.motion.mode = MovementMode::Walk;
            worm.motion.peak_y = worm.pos.y;
        }
        return;
    }

    // A parked jetpack (#340): ↑ takes off; Jump, back-jump or losing control ends it.
    if worm.motion.mode == MovementMode::Walk && matches!(worm.motion.tool, Tool::Jetpack { .. }) {
        if controlled.is_none() || intent.jump || intent.back_jump {
            worm.motion.tool = Tool::None;
        } else if intent.up && !intent.fine {
            worm.motion.mode = MovementMode::Jetpack;
            worm.motion.peak_y = worm.pos.y;
        }
    }

    match worm.motion.mode {
        MovementMode::Walk => {
            if worm.motion.windup > 0 {
                // Crouching (#477): a second Jump leaps straight up; otherwise the crouch
                // runs out into a forward leap. Losing control or the ground cancels it.
                if controlled.is_none() || !grounded(t, worm.pos, r) {
                    worm.motion.windup = 0;
                } else if intent.jump {
                    launch(worm, p.high_jump, true);
                    return;
                } else if intent.back_jump {
                    launch(worm, p.back_jump, false);
                    return;
                } else {
                    face(worm, intent.dir);
                    worm.motion.windup -= 1;
                    if worm.motion.windup == 0 {
                        launch(worm, p.jump, false);
                    }
                    return;
                }
            }
            if intent.jump {
                worm.motion.windup = p.jump_windup_ticks.max(1);
                worm.motion.walk_accum = Fx::ZERO;
                face(worm, intent.dir);
                return;
            }
            if intent.back_jump {
                launch(worm, p.back_jump, false);
                return;
            }
            if !grounded(t, worm.pos, r) {
                // Ground removed underneath (crater, debris): start falling.
                leave_ground(worm);
            } else if intent.dir == 0 {
                worm.motion.walk_accum = Fx::ZERO;
                worm.motion.walk_ticks = 0;
                return;
            } else {
                // The first tap the other way only turns it (as in Worms), so it can face
                // about to aim without taking a step.
                let facing = if worm.motion.facing == Facing::Left {
                    -1
                } else {
                    1
                };
                if intent.dir != facing {
                    face(worm, intent.dir);
                    worm.motion.walk_accum = Fx::ZERO;
                    worm.motion.walk_ticks = 0;
                    return;
                }
                worm.motion.walk_ticks = worm.motion.walk_ticks.saturating_add(1);
                let speed = if intent.fine {
                    p.fine_walk_speed
                } else if worm.motion.walk_ticks < WALK_RAMP_TICKS {
                    // Easing in: a tap nudges, a hold walks.
                    let k = Fx::from_ratio(worm.motion.walk_ticks as i64, WALK_RAMP_TICKS as i64);
                    p.fine_walk_speed + (p.walk_speed - p.fine_walk_speed) * k
                } else {
                    p.walk_speed
                };
                // A scout leader runs (#715).
                let speed = if worm.fleet {
                    speed * Fx::from_ratio(3, 2)
                } else {
                    speed
                };
                worm.motion.walk_accum += speed;
                while worm.motion.walk_accum >= Fx::ONE {
                    worm.motion.walk_accum -= Fx::ONE;
                    let before = worm.pos;
                    match walk_pixel(t, &mut worm.pos, intent.dir, p) {
                        Step::Moved => {}
                        Step::Blocked => {
                            worm.motion.walk_accum = Fx::ZERO;
                            break;
                        }
                        // A careful step never walks off a ledge (#488).
                        Step::WalkedOff if intent.fine => {
                            worm.pos = before;
                            worm.motion.walk_accum = Fx::ZERO;
                            break;
                        }
                        Step::WalkedOff => {
                            leave_ground(worm);
                            worm.vel = Vec2Fx::new(speed * intent.dir, Fx::ZERO);
                            worm.motion.coyote = COYOTE_TICKS;
                            break;
                        }
                    }
                }
                return;
            }
        }
        MovementMode::Air => {
            if intent.jump && controlled.is_some() {
                if worm.motion.coyote > 0 {
                    // Just walked off a ledge: the jump still counts, at once (#488).
                    worm.motion.coyote = 0;
                    launch(worm, p.jump, false);
                } else {
                    worm.motion.jump_buffer = JUMP_BUFFER_TICKS;
                }
            }
        }
        MovementMode::Rope | MovementMode::Jetpack => {
            // No controller (turn over): let go.
            if controlled.is_none() || intent.jump {
                drop_tool(worm);
            }
        }
        MovementMode::Parachute => {
            if intent.jump {
                drop_tool(worm);
            }
        }
        MovementMode::Dead | MovementMode::Riding => return,
    }

    // --- Airborne ---
    worm.motion.jump_buffer = worm.motion.jump_buffer.saturating_sub(1);
    worm.motion.coyote = worm.motion.coyote.saturating_sub(1);
    let mut v = worm.vel + Vec2Fx::new(Fx::ZERO, p.gravity);
    // A high jump steers a little with ←/→ while its owner still controls it.
    let steering = worm.motion.mode == MovementMode::Air && worm.motion.steer;
    if steering && controlled.is_some() && intent.dir != 0 {
        face(worm, intent.dir);
        let push = p.air_steer * intent.dir;
        let max = p.air_steer_max;
        // Push only up to the cap: never slow a faster (knocked-back) worm.
        if push > Fx::ZERO && v.x < max {
            v.x = (v.x + push).min(max);
        } else if push < Fx::ZERO && v.x > -max {
            v.x = (v.x + push).max(-max);
        }
    }
    // Velocity to keep when this tick's displacement differs from it (rope constraint).
    let mut stored: Option<Vec2Fx> = None;
    match worm.motion.tool.clone() {
        Tool::Rope {
            anchor,
            length,
            max,
            climb,
            elastic,
            bends,
        } if worm.motion.mode == MovementMode::Rope => {
            let old_length = length;
            if elastic {
                v.x += ROPE_SWING * intent.dir;
            } else if intent.dir != 0 {
                v += pump(worm.pos - anchor, intent.dir);
            }
            let mut length = length;
            // Shift + ↑/↓ aims a weapon instead of climbing (#489).
            let climbing = !intent.fine;
            if intent.up && climbing {
                length = (length - climb).max(ROPE_MIN);
            }
            if intent.down && climbing {
                // The whole line, wrapped part included, is at most `max` long.
                length = (length + climb).min((max - wrapped(anchor, &bends)).max(ROPE_MIN));
            }
            // Climbing keeps the angular momentum, as on a real rope: a shorter line swings
            // faster, so climbing at the bottom and paying out at the ends pumps (#499).
            if !elastic && length < old_length && !length.is_zero() {
                let r = worm.pos - anchor;
                let rl = r.length();
                if !rl.is_zero() {
                    let u = r / rl;
                    let radial = u * v.dot(u);
                    let gain = (old_length / length).min(ROPE_CLIMB_GAIN_MAX);
                    v = radial + (v - radial) * gain;
                }
            }
            let next = worm.pos + v;
            let d = next - anchor;
            let dist = d.length();
            if dist > length && !dist.is_zero() {
                let u = d / dist;
                if elastic {
                    // Bungee: spring back towards the rest length, with a little damping.
                    v -= u * ((dist - length) * BUNGEE_K);
                    v -= v / 64;
                } else {
                    // Rope: the line holds. Move onto the circle this tick, and keep only
                    // the velocity along the swing (the outward part is absorbed).
                    let out = v.dot(u);
                    if out > Fx::ZERO {
                        v -= u * out;
                    }
                    stored = Some(v);
                    v = anchor + u * length - worm.pos;
                }
            }
            worm.motion.tool = Tool::Rope {
                anchor,
                length,
                max,
                climb,
                elastic,
                bends,
            };
            worm.motion.peak_y = worm.pos.y; // no fall damage while hanging
        }
        Tool::Jetpack { fuel, thrust } if worm.motion.mode == MovementMode::Jetpack => {
            // Shift + ↑ aims a weapon instead of thrusting (#489).
            let up = intent.up && !intent.fine;
            let burning = fuel > 0 && (up || intent.dir != 0);
            if burning {
                if up {
                    v.y -= thrust;
                }
                v.x += JET_SIDE * intent.dir;
            }
            v.x = v.x.clamp(-JET_MAX_X, JET_MAX_X);
            v.y = v.y.clamp(-JET_MAX_UP, JET_MAX_DOWN);
            let fuel = fuel - burning as u32;
            worm.motion.tool = Tool::Jetpack { fuel, thrust };
            worm.motion.peak_y = worm.pos.y;
            if fuel == 0 {
                drop_tool(worm);
            }
        }
        Tool::Parachute { fall } if worm.motion.mode == MovementMode::Parachute => {
            v.y = v.y.min(fall);
            v.x = CHUTE_DRIFT * intent.dir;
            worm.motion.peak_y = worm.pos.y;
        }
        _ => {}
    }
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
            if (floor || stuck) && worm.motion.mode != MovementMode::Rope {
                worm.motion.peak_y = worm.motion.peak_y.min(worm.pos.y);
                // Flung by a blast: bounce and slide until it comes to rest (#487).
                let flung = worm.motion.flung != Fling::No && worm.motion.mode == MovementMode::Air;
                if let (true, Some(n)) = (flung, n.filter(|_| floor)) {
                    if let Some(v) = skid(worm, id, v, n, p, events) {
                        worm.vel = v;
                        // Off the surface a hair, so next tick's sweep can travel along it
                        // instead of starting in contact (pixel staircases stop it dead).
                        let off = worm.pos + n * Fx::HALF;
                        if disk_free(t, off, r) {
                            worm.pos = off;
                        }
                        drown_if_out(worm, id, t, p, events);
                        return;
                    }
                }
                // How hard it hit: the speed into the surface (#574).
                let into = n.map_or(v.y, |n| -v.dot(n)).max(Fx::ZERO);
                land(worm, id, into, t, p, events);
                return;
            }
            // Pinned against a wall it can't slide down (pixel centres a hair inside the
            // radius on every row) with nothing below to stand on: step off the surface so it
            // can fall, or it hangs there forever (#181).
            if (worm.pos - from).length() < Fx::from_ratio(1, 16) {
                if let Some(n) = n {
                    let off = worm.pos + n * Fx::HALF;
                    if disk_free(t, off, r) {
                        worm.pos = off;
                    }
                }
            }
            if let Some(n) = n {
                let vn = v.dot(n);
                if vn < Fx::ZERO {
                    v -= n * (vn * (Fx::ONE + p.wall_restitution));
                }
            }
        }
    }
    worm.vel = stored.unwrap_or(v);
    worm.motion.peak_y = worm.motion.peak_y.min(worm.pos.y);
    if worm.motion.mode == MovementMode::Rope {
        wrap_rope(worm, t);
    }

    drown_if_out(worm, id, t, p, events);
}

/// Length of the wrapped (fixed) part of a rope: the bends' segments up to `anchor`.
fn wrapped(anchor: Vec2Fx, bends: &[Bend]) -> Fx {
    let mut total = Fx::ZERO;
    let mut next = anchor;
    for b in bends.iter().rev() {
        total += (next - b.at).length();
        next = b.at;
    }
    total
}

/// Most pivots one rope may wrap round, so a rope tangled in rubble stays cheap.
const MAX_BENDS: usize = 16;
/// A terrain hit this close to the current pivot is the pivot's own wall, not a new corner.
const PIVOT_SLOP: Fx = Fx::from_int(3);

/// Wrap the rope round corners it swings into, and unwrap it when the worm swings back
/// (#489), as a ninja rope does. The free length shrinks by the segment that became fixed.
fn wrap_rope(worm: &mut crate::entities::Worm, t: &Terrain) {
    let pos = worm.pos;
    let Tool::Rope {
        anchor,
        length,
        bends,
        elastic: false,
        ..
    } = &mut worm.motion.tool
    else {
        return; // a bungee stretches straight through
    };
    let sign = |c: Fx| (c > Fx::ZERO) as i8 - (c < Fx::ZERO) as i8;
    let cross = |a: Vec2Fx, b: Vec2Fx| a.x * b.y - a.y * b.x;
    // Unwrap: the worm has swung back across the line through the last two pivots, and can
    // see the earlier pivot past the corner (pixel corners make the sign alone flicker).
    let clear = |from: Vec2Fx| match t.first_solid_along_fx(pos, from) {
        None => true,
        Some(h) => {
            let q = Vec2Fx::from_ints(h.before.x, h.before.y) + Vec2Fx::new(Fx::HALF, Fx::HALF);
            (q - from).length() <= PIVOT_SLOP
        }
    };
    while let Some(b) = bends.last().copied() {
        let c = sign(cross(*anchor - b.at, pos - *anchor));
        if c == 0 || c == b.side || !clear(b.at) {
            break;
        }
        *length += (*anchor - b.at).length();
        *anchor = b.at;
        bends.pop();
    }
    // Wrap: the straight line from the worm to the pivot runs into terrain.
    for _ in 0..2 {
        if bends.len() >= MAX_BENDS {
            break;
        }
        let Some(hit) = t.first_solid_along_fx(pos, *anchor) else {
            break;
        };
        let q = Vec2Fx::from_ints(hit.before.x, hit.before.y) + Vec2Fx::new(Fx::HALF, Fx::HALF);
        let seg = (q - *anchor).length();
        if seg <= PIVOT_SLOP || (pos - q).length() < PIVOT_SLOP {
            break;
        }
        let side = sign(cross(q - *anchor, pos - q));
        if side == 0 {
            break;
        }
        bends.push(Bend { at: *anchor, side });
        *anchor = q;
        *length = (*length - seg).max(ROPE_MIN);
    }
}

/// A flung worm touching ground with normal `n` at velocity `v` (#487): it bounces if it
/// hit hard, else slides on, slowed by friction and pulled down slopes by gravity. Returns
/// the velocity to go on with, or `None` once it has come to rest (the caller lands it).
fn skid(
    worm: &mut crate::entities::Worm,
    id: WormId,
    v: Vec2Fx,
    n: Vec2Fx,
    p: &MovementParams,
    events: &mut EventQueue,
) -> Option<Vec2Fx> {
    let into = -v.dot(n); // speed into the ground
                          // The first touch after a blast is free; later ones hurt by how hard they hit (#574).
    if worm.motion.flung == Fling::Fresh {
        worm.motion.flung = Fling::Touched;
    } else {
        let dmg = if worm.fleet {
            Fx::ZERO
        } else {
            p.fall_damage(into)
        };
        if dmg > Fx::ZERO {
            damage(worm, id, dmg, DamageSource::Fall, events);
            if !worm.is_present() {
                return Some(Vec2Fx::ZERO);
            }
        }
    }
    worm.motion.peak_y = worm.pos.y;
    worm.motion.skid = worm.motion.skid.saturating_add(1);
    let e = if into > BOUNCE_MIN {
        RESTITUTION
    } else {
        Fx::ZERO
    };
    let along = v + n * into; // the part along the surface
    let along = along - along * SLIDE_FRICTION;
    let v = along + n * (into.max(Fx::ZERO) * e);
    let gentle = -n.y >= GENTLE;
    let resting = e.is_zero() && v.length() < SLIDE_STOP && gentle;
    if resting || worm.motion.skid >= SKID_MAX {
        None
    } else {
        Some(v)
    }
}

/// How far past a side of the map a mole may fly before it's lost (#584), px. Thrown past
/// an edge it keeps flying over the sea that runs on beyond the land, and drowns where it
/// lands in it; this only catches one that never comes down (a jetpack, low gravity).
pub const OFF_MAP_MARGIN_PX: i32 = 1024;

/// Kill `worm` if its centre is in the sea or it has left the world. Returns whether it died.
/// With anti-sink (#523), a mole in the sea is put back on land instead (see [`rescue_spot`]),
/// emitting a splash and a `Teleported`; that doesn't count as dying.
fn drown_if_out(
    worm: &mut crate::entities::Worm,
    id: WormId,
    t: &Terrain,
    p: &MovementParams,
    events: &mut EventQueue,
) -> bool {
    let r = p.radius;
    let margin = Fx::from_int(OFF_MAP_MARGIN_PX);
    let gone = worm.pos.y > Fx::from_int(t.height() as i32) + r * 2
        || worm.pos.x < -margin
        || worm.pos.x > Fx::from_int(t.width() as i32) + margin;
    // The sea runs on past the map's sides (#584): a mole that reaches it drowns there.
    let sea = worm.pos.y >= t.water_level;
    if sea && !gone && p.anti_sink {
        if let Some(to) = rescue_spot(t, worm.pos, r) {
            events.push(SimEvent::Splash {
                pos: worm.pos,
                strength: Fx::ONE,
            });
            events.push(SimEvent::Teleported {
                worm: id,
                from: worm.pos,
                to,
            });
            worm.pos = to;
            worm.vel = Vec2Fx::ZERO;
            worm.motion.tool = Tool::None;
            worm.motion.flung = Fling::No;
            worm.motion.mode = MovementMode::Air;
            worm.motion.peak_y = to.y;
            return false;
        }
    }
    let out = sea || gone;
    if sea {
        events.push(SimEvent::Splash {
            pos: worm.pos,
            strength: Fx::ONE,
        });
        let hp = worm.health;
        damage(worm, id, hp, DamageSource::Drown, events);
    } else if gone {
        // Lost without reaching water: no splash, and it isn't drowning (#584).
        let hp = worm.health;
        damage(worm, id, hp, DamageSource::OffMap, events);
    }
    out
}

/// Where anti-sink puts a mole sinking at `from` (#523): standing on the nearest column's top
/// surface above the sea within [`ANTI_SINK_REACH`] px, nearest first and ties to −x, with
/// room for its disk. Scans every other column. `None` when there's no land at all.
fn rescue_spot(t: &Terrain, from: Vec2Fx, r: Fx) -> Option<Vec2Fx> {
    let x0 = from.x.round_int() as i32;
    let sea = t.water_level.floor_int().clamp(0, t.height() as i64) as i32;
    let lift = r.ceil_int() as i32 + 1;
    let column = |x: i32| -> Option<Vec2Fx> {
        if x < 0 || x >= t.width() as i32 {
            return None;
        }
        let top = (0..sea).find(|&y| t.solid_at(x, y))?;
        let at = Vec2Fx::new(Fx::from_int(x), Fx::from_int(top - lift));
        (top > lift && disk_free(t, at, r)).then_some(at)
    };
    (0..=ANTI_SINK_REACH)
        .step_by(2)
        .find_map(|d| column(x0 - d).or_else(|| column(x0 + d)))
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
        run_with(w, t, ticks, &MovementParams::default(), f)
    }

    fn run_with(
        w: &mut Worm,
        t: &Terrain,
        ticks: u32,
        p: &MovementParams,
        f: impl Fn(u32) -> Buttons,
    ) -> EventQueue {
        let p = p.clone();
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
    fn standing_worm_drowns_when_the_sea_rises_over_it() {
        let mut t = level();
        let mut w = worm_at(30, 100);
        run(&mut w, &t, 10, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        // Sea just below the worm's centre: safe.
        t.water_level = w.pos.y + Fx::ONE;
        run(&mut w, &t, 10, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        // Sea rises over it while it stands still.
        t.water_level = Fx::from_int(90);
        let mut ev = run(&mut w, &t, 1, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Dead);
        assert!(ev.drain().any(|e| matches!(
            e,
            SimEvent::Died {
                source: DamageSource::Drown,
                ..
            }
        )));
    }

    #[test]
    fn anti_sink_puts_a_sinking_mole_back_on_the_nearest_land() {
        // #523: the sea rises over a mole on the low floor (x < 60, top 100) while the step
        // (x >= 60, top 94) stays dry; it lands on the step instead of drowning.
        let mut t = level();
        let p = MovementParams {
            anti_sink: true,
            ..MovementParams::default()
        };
        let mut w = worm_at(40, 100);
        run_with(&mut w, &t, 10, &p, |_| Buttons::empty());
        // The mole's centre is at y = 95; the step's surface (94) stays just above the sea.
        t.water_level = Fx::from_int(95);
        let mut ev = run_with(&mut w, &t, 1, &p, |_| Buttons::empty());
        let ev: Vec<_> = ev.drain().collect();
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Teleported { .. })));
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Died { .. })));
        assert!(
            w.pos.x >= Fx::from_int(60),
            "on the nearest dry land: {:?}",
            w.pos
        );
        run_with(&mut w, &t, 30, &p, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk, "standing: {:?}", w.pos);
        assert!(w.health == Fx::from_int(100), "unhurt");
        // With nothing above the sea at all, it drowns after all.
        t.water_level = Fx::from_int(60);
        run_with(&mut w, &t, 1, &p, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Dead);
        // And leaving the map far behind still kills (#584: not just past the edge).
        let mut gone = worm_at(40, 100);
        gone.pos.x = Fx::from_int(-2 * OFF_MAP_MARGIN_PX);
        let t = level();
        run_with(&mut gone, &t, 1, &p, |_| Buttons::empty());
        assert_eq!(gone.motion.mode, MovementMode::Dead);
    }

    #[test]
    fn worm_walking_down_into_the_sea_drowns() {
        let mut t = level();
        // Floor at x >= 60 is 94, at x < 60 it is 100: water between their centre heights.
        let mut w = worm_at(80, 94);
        run(&mut w, &t, 10, |_| Buttons::empty());
        t.water_level = Fx::from_int(93);
        run(&mut w, &t, 5, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk, "{:?}", w.pos);
        run(&mut w, &t, 200, |_| Buttons::LEFT);
        assert_eq!(w.motion.mode, MovementMode::Dead, "{:?}", w.pos);
        assert!(
            w.pos.x > Fx::from_int(40),
            "drowned at the shore, not the edge"
        );
    }

    #[test]
    fn a_worm_pushed_into_a_wall_under_an_overhang_gets_out_and_lands() {
        // A tall wall at x >= 100 with a floor at y = 200: the worm's centre is 1.5 px
        // inside the wall's face and there is no room straight up (#181).
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            for y in 0..256 {
                if x >= 100 || y >= 200 {
                    t.set(x, y, m::SOIL);
                }
            }
        }
        t.finish_tick();
        let mut w = Worm::new(
            TeamId(0),
            Vec2Fx::new(Fx::from_ratio(1015, 10), Fx::from_int(120)),
            Fx::from_int(100),
        );
        w.vel = Vec2Fx::new(Fx::ZERO, Fx::from_int(1));
        run(&mut w, &t, 180, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk, "{:?} {:?}", w.pos, w.vel);
        assert!(
            w.pos.x <= Fx::from_int(96) && w.pos.y > Fx::from_int(190),
            "{:?}",
            w.pos
        );
    }

    #[test]
    fn a_worm_pinned_against_a_wall_slides_off_and_falls() {
        // Wall pixel centres at x = 100.5, worm centre 4.98 px away: every row's pixel comes
        // within the 5-px radius as it moves down, yet 1 px down is free, so it was neither
        // landing nor falling (#181; seen in cavern AI matches).
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            for y in 0..256 {
                if x >= 100 || y >= 200 {
                    t.set(x, y, m::SOIL);
                }
            }
        }
        t.finish_tick();
        let mut w = Worm::new(
            TeamId(0),
            Vec2Fx::new(Fx::from_ratio(9552, 100), Fx::from_ratio(12001, 100)),
            Fx::from_int(100),
        );
        w.vel = Vec2Fx::new(Fx::from_ratio(-2, 100), Fx::from_int(12));
        run(&mut w, &t, 120, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk, "{:?} {:?}", w.pos, w.vel);
        assert!(w.pos.y > Fx::from_int(190), "{:?}", w.pos);
    }

    #[test]
    fn an_entombed_worm_stands_instead_of_hanging_in_the_air() {
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            for y in 0..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        let mut w = Worm::new(TeamId(0), Vec2Fx::from_ints(128, 128), Fx::from_int(100));
        w.vel = Vec2Fx::new(Fx::ZERO, Fx::from_int(3));
        run(&mut w, &t, 5, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert_eq!(w.vel, Vec2Fx::ZERO);
        assert_eq!(w.pos, Vec2Fx::from_ints(128, 128));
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

    /// Drive `w` for `n` ticks with `buttons(i)`, returning its highest point (least y).
    fn drive(w: &mut Worm, t: &Terrain, n: usize, buttons: impl Fn(usize) -> Buttons) -> Fx {
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let mut prev = Buttons::empty();
        let mut peak = w.pos.y;
        for i in 0..n {
            let now = buttons(i);
            step(
                w,
                wid(0),
                t,
                Some(&Intent::from_buttons(now, prev)),
                &p,
                &mut ev,
            );
            prev = now;
            peak = peak.min(w.pos.y);
        }
        peak
    }

    #[test]
    fn jump_crouches_then_leaps_forward_higher_and_further() {
        let t = flat();
        let p = MovementParams::default();
        let mut j = worm_at(60, 200);
        drive(&mut j, &t, 10, |_| Buttons::empty());
        let (x0, y0) = (j.pos.x, j.pos.y);
        // The crouch: it stays put (arrows only turn it) until the windup runs out.
        let wind = p.jump_windup_ticks as usize;
        drive(&mut j, &t, wind - 1, |i| {
            if i == 0 {
                Buttons::JUMP
            } else {
                Buttons::RIGHT
            }
        });
        assert_eq!(j.motion.mode, MovementMode::Walk, "still crouching");
        assert_eq!(j.pos, Vec2Fx::new(x0, y0), "a crouch doesn't walk");
        let peak = drive(&mut j, &t, 120, |_| Buttons::empty());
        assert_eq!(j.motion.mode, MovementMode::Walk, "landed");
        assert!(
            j.pos.x > x0 + Fx::from_int(80),
            "leaps ~90 px: {:?}",
            j.pos.x - x0
        );
        assert!(
            y0 - peak > Fx::from_int(35),
            "leaps ~40 px high: {:?}",
            y0 - peak
        );
        assert_eq!(j.health, Fx::from_int(100), "no fall damage on flat ground");
    }

    /// Flat ground at y = 100 up to x = 100, then a 50-px drop to y = 150.
    fn ledge() -> Terrain {
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            let top = if x < 100 { 100 } else { 150 };
            for y in top..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        t
    }

    #[test]
    fn a_tap_the_other_way_turns_on_the_spot() {
        let t = flat();
        let mut w = worm_at(60, 200);
        drive(&mut w, &t, 10, |_| Buttons::empty());
        assert_eq!(w.motion.facing, Facing::Right);
        let x0 = w.pos.x;
        drive(&mut w, &t, 1, |_| Buttons::LEFT);
        assert_eq!(w.motion.facing, Facing::Left, "turned");
        assert_eq!(w.pos.x, x0, "without a step");
        // Held, it walks.
        drive(&mut w, &t, 30, |_| Buttons::LEFT);
        assert!(w.pos.x < x0 - Fx::from_int(15));
    }

    #[test]
    fn walking_eases_in_so_a_tap_nudges_and_a_hold_walks() {
        let t = flat();
        let mut w = worm_at(60, 200);
        drive(&mut w, &t, 10, |_| Buttons::empty());
        let x0 = w.pos.x;
        drive(&mut w, &t, 4, |_| Buttons::RIGHT);
        let tapped = w.pos.x - x0;
        assert!(
            tapped >= Fx::ONE && tapped <= Fx::from_int(3),
            "a short tap nudges: {tapped:?}"
        );
        drive(&mut w, &t, 10, |_| Buttons::empty());
        let x1 = w.pos.x;
        drive(&mut w, &t, 60, |_| Buttons::RIGHT);
        let held = w.pos.x - x1;
        assert!(held > Fx::from_int(45), "a hold walks: {held:?}");
    }

    #[test]
    fn a_careful_step_never_walks_off_a_ledge() {
        let t = ledge();
        let mut w = worm_at(80, 100);
        drive(&mut w, &t, 10, |_| Buttons::empty());
        drive(&mut w, &t, 300, |_| Buttons::RIGHT | Buttons::FINE);
        assert_eq!(w.motion.mode, MovementMode::Walk, "still on the ledge");
        assert!(
            w.pos.x > Fx::from_int(95),
            "walked right up to the edge: {:?}",
            w.pos.x
        );
        // An ordinary walk goes over.
        drive(&mut w, &t, 60, |_| Buttons::RIGHT);
        assert!(w.pos.y > Fx::from_int(120), "fell off: {:?}", w.pos.y);
    }

    #[test]
    fn jump_just_after_walking_off_a_ledge_still_leaps() {
        let t = ledge();
        let mut w = worm_at(80, 100);
        drive(&mut w, &t, 10, |_| Buttons::empty());
        // Walk until it drops off, then press Jump two ticks later.
        let mut off_at = None;
        for i in 0..200 {
            let b = match off_at {
                Some(o) if i == o + 2 => Buttons::RIGHT | Buttons::JUMP,
                _ => Buttons::RIGHT,
            };
            drive(&mut w, &t, 1, |_| b);
            if off_at.is_none() && w.motion.mode == MovementMode::Air {
                off_at = Some(i);
            }
            if off_at.is_some_and(|o| i == o + 2) {
                break;
            }
        }
        assert!(off_at.is_some());
        assert!(w.vel.y < Fx::ZERO, "leapt: {:?}", w.vel);
    }

    #[test]
    fn jump_pressed_just_before_landing_still_counts() {
        let t = flat();
        let p = MovementParams::default();
        // Dropped from 30 px up: Jump a few ticks before touching down.
        let mut w = worm_at(60, 170);
        w.motion.mode = MovementMode::Air;
        let mut prev = Buttons::empty();
        let mut ev = EventQueue::default();
        let mut pressed_at = None;
        for i in 0..60 {
            // Press once, ~4 ticks above the ground.
            let low = w.pos.y > Fx::from_int(186) && pressed_at.is_none();
            let now = if low { Buttons::JUMP } else { Buttons::empty() };
            if low {
                pressed_at = Some(i);
            }
            step(
                &mut w,
                wid(0),
                &t,
                Some(&Intent::from_buttons(now, prev)),
                &p,
                &mut ev,
            );
            prev = now;
            if w.motion.mode == MovementMode::Walk {
                break;
            }
        }
        assert!(pressed_at.is_some());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert!(w.motion.windup > 0, "landing went straight into the crouch");
        // Too early (well over the buffer before landing) doesn't count.
        let mut e = worm_at(60, 100);
        e.motion.mode = MovementMode::Air;
        drive(&mut e, &t, 120, |i| {
            if i == 0 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            }
        });
        assert_eq!(e.motion.mode, MovementMode::Walk);
        assert_eq!(e.motion.windup, 0);
    }

    #[test]
    fn a_second_press_while_crouching_leaps_straight_up_and_steers() {
        let t = flat();
        let mut f = worm_at(60, 200);
        drive(&mut f, &t, 10, |_| Buttons::empty());
        let peak_fwd = {
            let mut g = f.clone();
            drive(&mut g, &t, 120, |i| {
                if i == 0 {
                    Buttons::JUMP
                } else {
                    Buttons::empty()
                }
            })
        };
        let (x0, y0) = (f.pos.x, f.pos.y);
        let mut h = f.clone();
        let peak = drive(&mut h, &t, 160, |i| {
            if i == 0 || i == 8 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            }
        });
        assert_eq!(h.motion.mode, MovementMode::Walk, "landed");
        assert!((h.pos.x - x0).abs() <= Fx::from_int(1), "straight up");
        assert!(y0 - peak > Fx::from_int(65), "~70 px high: {:?}", y0 - peak);
        assert!(
            peak < peak_fwd - Fx::from_int(20),
            "higher than a forward jump"
        );
        assert_eq!(
            h.health,
            Fx::from_int(100),
            "no fall damage landing where it rose"
        );
        // Held → during the leap drifts it a little that way.
        let mut s = f.clone();
        drive(&mut s, &t, 160, |i| match i {
            0 | 8 => Buttons::JUMP,
            9..=70 => Buttons::RIGHT, // in the air, not walking once it lands
            _ => Buttons::empty(),
        });
        let drift = s.pos.x - x0;
        assert!(
            drift > Fx::from_int(15) && drift < Fx::from_int(45),
            "steered a little: {drift:?}"
        );
        // A forward jump doesn't steer.
        let mut n = f.clone();
        let mut m = f.clone();
        // Mid-air (before either lands), holding ← changes nothing.
        drive(&mut n, &t, 60, |i| {
            if i == 0 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            }
        });
        drive(&mut m, &t, 60, |i| match i {
            0 => Buttons::JUMP,
            1..=30 => Buttons::empty(),
            _ => Buttons::LEFT,
        });
        assert_eq!(n.motion.mode, MovementMode::Air);
        assert_eq!(m.pos, n.pos, "no air control on a forward jump");
    }

    /// A ledge (top 200) for x < 120 above ground `step` px lower.
    fn cliff(step: i32) -> Terrain {
        let mut t = Terrain::new(512, 512, &MaterialTable::standard());
        for x in 0..512 {
            let top = if x < 120 { 200 } else { 200 + step };
            for y in top..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        t
    }

    #[test]
    fn jumping_down_a_step_does_not_hurt() {
        // #561: a forward jump off a 90 px ledge, and a steered high jump off a 60 px one,
        // land below for free.
        let mut w = worm_at(110, 200);
        run(&mut w, &cliff(90), 30, |_| Buttons::empty());
        run(&mut w, &cliff(90), 200, |i| {
            if i == 0 {
                Buttons::JUMP
            } else {
                Buttons::empty()
            }
        });
        assert!(w.pos.y > Fx::from_int(280), "landed below: {:?}", w.pos);
        assert_eq!(w.health, Fx::from_int(100));
        let mut w = worm_at(112, 200);
        run(&mut w, &cliff(60), 30, |_| Buttons::empty());
        run(&mut w, &cliff(60), 200, |i| match i {
            0 | 5 => Buttons::JUMP,
            _ => Buttons::RIGHT,
        });
        assert!(w.pos.y > Fx::from_int(250), "landed below: {:?}", w.pos);
        assert_eq!(w.health, Fx::from_int(100));
    }

    #[test]
    fn fall_damage_goes_by_landing_speed() {
        // #574: free up to the safe speed (a 150 px drop at standard gravity), then 12 HP
        // per px/tick, capped.
        let p = MovementParams::default();
        assert_eq!(p.fall_damage(Fx::from_int(5)), Fx::ZERO);
        assert_eq!(p.fall_damage(FALL_SAFE_SPEED), Fx::ZERO);
        assert_eq!(p.fall_damage(Fx::from_int(7)), Fx::from_int(12));
        assert_eq!(p.fall_damage(Fx::from_int(12)), p.fall_damage_cap);
        assert_eq!(p.safe_drop_px().round_int(), 150);
    }

    #[test]
    fn the_same_drop_hurts_less_under_low_gravity() {
        // #574: by speed, not height. 260 px at standard gravity hurts; at half, it's gentle.
        let t = cliff(0);
        let drop = 260;
        let mut w = worm_at(30, 200 - drop);
        run(&mut w, &t, 300, |_| Buttons::empty());
        let normal = 100 - w.health.floor_int();
        let mut w = worm_at(30, 200 - drop);
        let mut p = MovementParams::default();
        p.gravity /= 2;
        run_with(&mut w, &t, 400, &p, |_| Buttons::empty());
        let low = 100 - w.health.floor_int();
        assert!(normal >= 15, "standard gravity: {normal}");
        assert_eq!(low, 0, "half gravity: {low}");
    }

    #[test]
    fn long_falls_hurt_and_are_capped() {
        let t = cliff(0);
        let p = MovementParams::default();
        let drop = 190;
        let mut w = worm_at(30, 200 - drop);
        let ev = run(&mut w, &t, 200, |_| Buttons::empty());
        // The speed it lands at (v² = 2gh, one tick's worth of discretisation either way).
        let lost = 100 - w.health.floor_int();
        assert!(
            (4..=9).contains(&lost),
            "a 190 px drop costs a few HP: {lost}"
        );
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
    fn a_mole_thrown_past_the_edge_flies_on_and_drowns_where_it_lands() {
        // #584: crossing a side edge used to be an instant "drowned". It keeps flying over
        // the sea beyond the land and drowns where it reaches the water.
        let flung = |water: i32| {
            let mut t = Terrain::new(256, 256, &MaterialTable::standard());
            for x in 0..256 {
                for y in 150..256 {
                    t.set(x, y, m::SOIL);
                }
            }
            t.water_level = Fx::from_int(water);
            t.finish_tick();
            let mut w = worm_at(240, 150);
            w.motion.mode = MovementMode::Air;
            w.motion.flung = Fling::Fresh;
            w.motion.peak_y = w.pos.y;
            w.vel = Vec2Fx::new(Fx::from_int(4), Fx::from_int(-4));
            let ev: Vec<_> = run(&mut w, &t, 600, |_| Buttons::empty()).drain().collect();
            (w, ev)
        };
        let (w, ev) = flung(200);
        assert_eq!(w.motion.mode, MovementMode::Dead);
        let splash = ev.iter().find_map(|e| match e {
            SimEvent::Splash { pos, .. } => Some(*pos),
            _ => None,
        });
        let splash = splash.expect("it splashes into the sea");
        assert!(
            splash.x > Fx::from_int(300),
            "well past the edge: {:?}",
            splash.x
        );
        assert!(splash.y >= Fx::from_int(200));
        assert!(ev.iter().any(|e| matches!(
            e,
            SimEvent::Died {
                source: DamageSource::Drown,
                ..
            }
        )));
        // No sea under it (water below the map): it falls out of the world, not "drowned".
        let (w, ev) = flung(10_000);
        assert_eq!(w.motion.mode, MovementMode::Dead);
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Splash { .. })));
        assert!(ev.iter().any(|e| matches!(
            e,
            SimEvent::Died {
                source: DamageSource::OffMap,
                ..
            }
        )));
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

    fn airborne(x: i32, y: i32) -> Worm {
        let mut w = Worm::new(TeamId(0), Vec2Fx::from_ints(x, y), Fx::from_int(100));
        w.motion.peak_y = w.pos.y;
        w
    }

    #[test]
    fn rope_wraps_round_a_corner_and_unwraps_on_the_way_back() {
        // A ceiling, and a pillar hanging from it right of the anchor (#489).
        let mut t = Terrain::new(256, 256, &MaterialTable::standard());
        for x in 0..256 {
            for y in 0..10 {
                t.set(x, y, m::ROCK);
            }
        }
        for x in 90..100 {
            for y in 10..50 {
                t.set(x, y, m::ROCK);
            }
        }
        t.finish_tick();
        let anchor = Vec2Fx::new(Fx::from_int(60) + Fx::HALF, Fx::from_int(10) + Fx::HALF);
        let mut w = airborne(66, 80);
        enter_tool(
            &mut w,
            ToolUse::Rope {
                anchor: Some(anchor),
                max: Fx::from_int(300),
                climb: Fx::ONE,
            },
        );
        w.vel = Vec2Fx::new(Fx::from_int(4), Fx::ZERO);
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let bends = |w: &Worm| match &w.motion.tool {
            Tool::Rope { bends, anchor, .. } => (bends.len(), *anchor),
            _ => panic!("let go"),
        };
        let mut wrapped_at = None;
        for _ in 0..40 {
            step(&mut w, wid(0), &t, Some(&Intent::default()), &p, &mut ev);
            if bends(&w).0 == 1 {
                wrapped_at = Some(bends(&w).1);
                break;
            }
        }
        let corner = wrapped_at.expect("wrapped round the pillar");
        assert!(
            (corner - Vec2Fx::from_ints(90, 50)).length() < Fx::from_int(4),
            "at its bottom corner: {corner:?}"
        );
        // Swinging round the pillar, the line holds from the corner.
        let Tool::Rope { length, .. } = w.motion.tool.clone() else {
            panic!()
        };
        for _ in 0..10 {
            step(&mut w, wid(0), &t, Some(&Intent::default()), &p, &mut ev);
            if bends(&w).0 == 1 {
                assert!((w.pos - bends(&w).1).length() <= length + Fx::ONE);
            }
        }
        // Thrown back the way it came, it unwraps.
        w.vel = Vec2Fx::new(Fx::from_int(-5), Fx::ZERO);
        let mut unwrapped = false;
        for _ in 0..60 {
            step(&mut w, wid(0), &t, Some(&Intent::default()), &p, &mut ev);
            if w.motion.mode == MovementMode::Rope && bends(&w).0 == 0 {
                unwrapped = true;
                break;
            }
        }
        assert!(unwrapped, "unwrapped");
        assert_eq!(bends(&w).1, anchor, "back on the first anchor");
    }

    /// A worm on a 60 px rope from (128, 10), at `deg` from straight down (to the right),
    /// moving at `v`.
    fn on_rope(deg: i32, v: Vec2Fx) -> Worm {
        let anchor = Vec2Fx::from_ints(128, 10);
        let (s, c) = Fx::from_int(deg).deg_to_rad().sin_cos();
        let mut w = airborne(128, 70);
        w.pos = anchor + Vec2Fx::new(s, c) * 60;
        enter_tool(
            &mut w,
            ToolUse::Rope {
                anchor: Some(anchor),
                max: Fx::from_int(200),
                climb: Fx::ONE,
            },
        );
        w.vel = v;
        w
    }

    #[test]
    fn a_push_at_the_bottom_of_the_swing_counts_most() {
        // #499: the same press at the bottom beats one with the line level.
        let bottom = pump(Vec2Fx::from_ints(0, 60), 1);
        let side = pump(Vec2Fx::from_ints(60, 0), 1);
        assert!(
            bottom.length() > side.length() * 3,
            "{bottom:?} vs {side:?}"
        );
        assert!(bottom.x > Fx::ZERO && pump(Vec2Fx::from_ints(0, 60), -1).x < Fx::ZERO);
    }

    #[test]
    fn climbing_through_the_bottom_speeds_the_swing_up() {
        let t = Terrain::new(256, 256, &MaterialTable::standard());
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let run = |climb: bool| {
            let mut w = on_rope(0, Vec2Fx::from_ints(3, 0));
            let i = Intent {
                up: climb,
                ..Intent::default()
            };
            for _ in 0..6 {
                step(&mut w, wid(0), &t, Some(&i), &p, &mut EventQueue::default());
            }
            w.vel.length()
        };
        let _ = &mut ev;
        let (still, climbed) = (run(false), run(true));
        assert!(
            climbed > still + Fx::from_ratio(1, 4),
            "{climbed:?} vs {still:?}"
        );
    }

    #[test]
    fn pumping_in_time_builds_a_big_swing() {
        // From hanging still, pressing the way the worm already swings takes it up past the
        // pivot's level in about 2 s; holding one way the whole time only leans the rope.
        let t = Terrain::new(256, 256, &MaterialTable::standard());
        let p = MovementParams::default();
        let highest = |timed: bool| {
            let mut w = on_rope(0, Vec2Fx::ZERO);
            let mut top = w.pos.y;
            for i in 0..600 {
                let dir = if timed && i >= 4 && w.vel.x < Fx::ZERO {
                    -1
                } else {
                    1
                };
                let input = Intent {
                    dir,
                    ..Intent::default()
                };
                step(
                    &mut w,
                    wid(0),
                    &t,
                    Some(&input),
                    &p,
                    &mut EventQueue::default(),
                );
                top = top.min(w.pos.y);
            }
            top
        };
        let (timed, held) = (highest(true), highest(false));
        assert!(
            timed < Fx::from_int(10),
            "past level with the pivot: {timed:?}"
        );
        assert!(
            held > timed + Fx::from_int(20),
            "held: {held:?}, timed: {timed:?}"
        );
    }

    #[test]
    fn rope_holds_its_length_swings_climbs_and_releases() {
        let t = level();
        // High enough that the arc's bottom clears the level's wall at x = 120.
        let anchor = Vec2Fx::from_ints(128, 10);
        let mut w = airborne(170, 40);
        enter_tool(
            &mut w,
            ToolUse::Rope {
                anchor: Some(anchor),
                max: Fx::from_int(200),
                climb: Fx::ONE,
            },
        );
        assert_eq!(w.motion.mode, MovementMode::Rope);
        let len0 = (w.pos - anchor).length();
        let (mut min_x, mut max_x) = (w.pos.x, w.pos.x);
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        for _ in 0..200 {
            step(&mut w, wid(0), &t, Some(&Intent::default()), &p, &mut ev);
            assert!(
                (w.pos - anchor).length() <= len0 + Fx::HALF,
                "the line holds"
            );
            min_x = min_x.min(w.pos.x);
            max_x = max_x.max(w.pos.x);
        }
        assert!(
            min_x < Fx::from_int(110) && max_x > Fx::from_int(150),
            "swings"
        );
        // Climb 30 px.
        let climb = Intent {
            up: true,
            ..Intent::default()
        };
        for _ in 0..30 {
            step(&mut w, wid(0), &t, Some(&climb), &p, &mut ev);
        }
        let Tool::Rope { length, .. } = w.motion.tool else {
            panic!("still roped");
        };
        assert_eq!(length, len0 - Fx::from_int(30));
        // Jump releases with momentum.
        let jump = Intent {
            jump: true,
            ..Intent::default()
        };
        step(&mut w, wid(0), &t, Some(&jump), &p, &mut ev);
        assert_eq!(w.motion.mode, MovementMode::Air);
        assert_eq!(w.motion.tool, Tool::None);
        // Losing control on a rope lets go too.
        let mut w2 = airborne(170, 40);
        enter_tool(
            &mut w2,
            ToolUse::Rope {
                anchor: Some(anchor),
                max: Fx::from_int(200),
                climb: Fx::ONE,
            },
        );
        step(&mut w2, wid(1), &t, None, &p, &mut ev);
        assert_eq!(w2.motion.mode, MovementMode::Air);
        // A miss changes nothing.
        let mut w3 = airborne(170, 60);
        enter_tool(
            &mut w3,
            ToolUse::Rope {
                anchor: None,
                max: Fx::from_int(200),
                climb: Fx::ONE,
            },
        );
        assert_eq!(w3.motion.mode, MovementMode::Air);
    }

    #[test]
    fn jetpack_thrusts_burns_fuel_and_runs_out() {
        let t = level();
        let mut w = worm_at(30, 99);
        run(&mut w, &t, 5, |_| Buttons::empty());
        let y0 = w.pos.y;
        enter_tool(
            &mut w,
            ToolUse::Jetpack {
                fuel: 60,
                thrust: Fx::from_ratio(1, 5),
            },
        );
        run(&mut w, &t, 59, |_| Buttons::UP);
        assert!(w.pos.y < y0 - Fx::from_int(20), "flew up: {:?}", w.pos.y);
        assert!(matches!(w.motion.tool, Tool::Jetpack { fuel: 1, .. }));
        run(&mut w, &t, 2, |_| Buttons::UP);
        assert_eq!(w.motion.mode, MovementMode::Air, "out of fuel");
    }

    fn jetpack() -> ToolUse {
        ToolUse::Jetpack {
            fuel: 300,
            thrust: Fx::from_ratio(1, 5),
        }
    }

    /// Flat ground at y = 200 on a 512 × 256 map.
    fn flat() -> Terrain {
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 0..512 {
            for y in 200..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        t
    }

    #[test]
    fn a_jetpack_lit_on_the_ground_waits_for_up() {
        // #340: lit, then a pause, then ↑ still flies, and nothing was wasted.
        let t = flat();
        let mut w = worm_at(100, 199);
        run(&mut w, &t, 5, |_| Buttons::empty());
        let y0 = w.pos.y;
        assert!(enter_tool(&mut w, jetpack()));
        assert!(!enter_tool(&mut w, jetpack()), "already lit: no second use");
        run(&mut w, &t, 30, |_| Buttons::empty());
        assert!(matches!(w.motion.tool, Tool::Jetpack { fuel: 300, .. }));
        run(&mut w, &t, 30, |_| Buttons::UP);
        assert_eq!(w.motion.mode, MovementMode::Jetpack);
        assert!(w.pos.y < y0 - Fx::from_int(20), "flew up: {:?}", w.pos.y);
    }

    #[test]
    fn a_parked_jetpack_walks_and_jump_puts_it_out() {
        let t = flat();
        let mut w = worm_at(100, 199);
        run(&mut w, &t, 5, |_| Buttons::empty());
        enter_tool(&mut w, jetpack());
        let x0 = w.pos.x;
        run(&mut w, &t, 30, |_| Buttons::RIGHT);
        assert!(w.pos.x > x0 + Fx::from_int(5), "→ alone moves it");
        assert!(matches!(w.motion.tool, Tool::Jetpack { .. }));
        run(&mut w, &t, 1, |_| Buttons::JUMP);
        assert_eq!(w.motion.tool, Tool::None);
    }

    #[test]
    fn a_jetpack_touching_down_stays_lit_and_crosses_ground_fast() {
        let t = flat();
        let mut w = worm_at(40, 199);
        run(&mut w, &t, 5, |_| Buttons::empty());
        enter_tool(&mut w, jetpack());
        let x0 = w.pos.x;
        // Up and right together: real sideways progress while climbing.
        run(&mut w, &t, 60, |_| Buttons::UP | Buttons::RIGHT);
        assert!(
            w.pos.x > x0 + Fx::from_int(90),
            "crossed {:?}",
            w.pos.x - x0
        );
        // Let go: it drops back to the ground, unhurt, still lit.
        run(&mut w, &t, 120, |_| Buttons::empty());
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert_eq!(w.health, Fx::from_int(100));
        assert!(matches!(w.motion.tool, Tool::Jetpack { .. }));
        run(&mut w, &t, 10, |_| Buttons::UP);
        assert_eq!(w.motion.mode, MovementMode::Jetpack, "takes off again");
        // Nobody controlling it (turn over): it goes out.
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        for _ in 0..200 {
            step(&mut w, wid(0), &t, None, &p, &mut ev);
        }
        assert_eq!(w.motion.tool, Tool::None);
    }

    #[test]
    fn parachute_caps_descent_and_lands_without_damage() {
        let t = level();
        let mut w = airborne(30, 0); // a 95 px drop: would hurt without a chute
        enter_tool(&mut w, ToolUse::Parachute(Fx::ONE));
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        for _ in 0..200 {
            step(&mut w, wid(0), &t, Some(&Intent::default()), &p, &mut ev);
            assert!(w.vel.y <= Fx::ONE);
        }
        assert_eq!(w.motion.mode, MovementMode::Walk);
        assert_eq!(w.health, Fx::from_int(100));
        // On the ground a parachute does nothing.
        enter_tool(&mut w, ToolUse::Parachute(Fx::ONE));
        assert_eq!(w.motion.mode, MovementMode::Walk);
    }

    #[test]
    fn bungee_catches_a_fall_and_bounces() {
        // A ledge (x < 100 at y = 100) over a deep pit.
        let mut t = Terrain::new(256, 512, &MaterialTable::standard());
        for x in 0..100 {
            for y in 100..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        let mut w = worm_at(90, 99);
        run(&mut w, &t, 5, |_| Buttons::empty());
        enter_tool(&mut w, ToolUse::Bungee(Fx::from_int(40)));
        let top = w.pos.y;
        let p = MovementParams::default();
        let mut ev = EventQueue::default();
        let mut prev = Buttons::empty();
        let (mut lowest, mut rose) = (top, false);
        for i in 0..400 {
            let now = if i < 30 {
                Buttons::RIGHT
            } else {
                Buttons::empty()
            };
            let intent = Intent::from_buttons(now, prev);
            prev = now;
            let y = w.pos.y;
            step(&mut w, wid(0), &t, Some(&intent), &p, &mut ev);
            if w.pos.y > lowest {
                lowest = w.pos.y;
            } else if w.pos.y < y && lowest > top + Fx::from_int(40) {
                rose = true;
            }
        }
        assert_eq!(w.motion.mode, MovementMode::Rope, "hanging on the cord");
        assert!(
            lowest > top + Fx::from_int(40),
            "stretched past the rest length"
        );
        assert!(lowest < top + Fx::from_int(200), "caught, not dropped");
        assert!(rose, "bounced back up");
        assert!(w.is_alive());
    }
}
