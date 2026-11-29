//! Entity records stored in [`crate::World`]'s arenas.
//!
//! These are **minimal placeholders** from #5 so the world, arenas and checksum have real
//! types to work with. Each is owned and extended by its system's issue: `Worm` by #17,
//! `Projectile` by #19, `Team` by #18. Add fields freely; every field is state and
//! automatically part of the checksum.

use crate::worm::Motion;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{PlayerId, TeamId, WeaponId, WormId};

/// A team.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Team {
    /// This team's id.
    pub id: TeamId,
    /// Index into the colour-blind-safe team palette (§11.4).
    pub palette_index: u8,
    /// Player whose input controls this team.
    pub player: PlayerId,
    /// Index into `worms` of the worm to play next (sequential worm select).
    pub next_worm: u32,
    /// Gave up; counts as eliminated.
    pub surrendered: bool,
    /// The team's worms, in play order.
    pub worms: Vec<WormId>,
}

/// A worm (§4.4). Movement lives in [`crate::worm`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Worm {
    /// Owning team.
    pub team: TeamId,
    /// Centre of the collision disk, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick (airborne only; walking moves whole pixels).
    pub vel: Vec2Fx,
    /// Hit points.
    pub health: Fx,
    /// Movement mode and controller state.
    pub motion: Motion,
}

impl Worm {
    /// A new airborne worm centred at `pos`; it settles onto the ground by itself.
    pub fn new(team: TeamId, pos: Vec2Fx, health: Fx) -> Worm {
        Worm {
            team,
            pos,
            vel: Vec2Fx::ZERO,
            health,
            motion: Motion {
                peak_y: pos.y,
                ..Motion::default()
            },
        }
    }

    /// `true` unless dead.
    pub fn is_alive(&self) -> bool {
        self.motion.mode != crate::worm::MovementMode::Dead
    }
}

/// A projectile in flight.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Projectile {
    /// Weapon that spawned it.
    pub weapon: WeaponId,
    /// Position, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick.
    pub vel: Vec2Fx,
    /// Ticks since spawn.
    pub age_ticks: u32,
}
