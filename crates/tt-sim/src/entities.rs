//! Entity records stored in [`crate::World`]'s arenas.
//!
//! These are **minimal placeholders** from #5 so the world, arenas and checksum have real
//! types to work with. Each is owned and extended by its system's issue: `Worm` by #17,
//! `Projectile` by #19, `Team` by #18. Add fields freely; every field is state and
//! automatically part of the checksum.

use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{TeamId, WeaponId};

/// A team.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Team {
    /// This team's id.
    pub id: TeamId,
    /// Index into the colour-blind-safe team palette (§11.4).
    pub palette_index: u8,
}

/// A worm.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Worm {
    /// Owning team.
    pub team: TeamId,
    /// Centre position, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick.
    pub vel: Vec2Fx,
    /// Hit points.
    pub health: Fx,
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
