//! Newtype identifiers. Never pass a bare `u32` across a crate boundary (CLAUDE.md §19).

use serde::{Deserialize, Serialize};

/// Generational handle into a `tt-sim` arena: `index` is the slot, `generation` is bumped each
/// time the slot is reused, so a stale handle never aliases a new entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntityId {
    /// Slot index (arena iteration order).
    pub index: u32,
    /// Slot generation.
    pub generation: u32,
}

macro_rules! entity_ids {
    ($($(#[$m:meta])* $name:ident;)*) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub EntityId);
    )*};
}

entity_ids! {
    /// A worm.
    WormId;
    /// A projectile in flight.
    ProjectileId;
    /// A crate pickup.
    CrateId;
    /// A vehicle instance.
    VehicleId;
    /// A placed mine.
    MineId;
    /// A map object: mine or oil barrel (§9.3).
    ObjectId;
    /// A burning flame (§7.2 `Burn`).
    FireId;
    /// A salvage drop lying in the world (ADR 0005).
    DropId;
}

macro_rules! index_ids {
    ($($(#[$m:meta])* $name:ident($ty:ty);)*) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub $ty);
    )*};
}

index_ids! {
    /// Index into the match's resolved, flat `WeaponTable` (CLAUDE.md §7.4). On disk and over
    /// the API weapons are addressed by their string `id`; this index exists only in a match.
    WeaponId(u16);
    /// Index into the resolved vehicle kind table.
    VehicleKindId(u16);
    /// A team in the match, `0..teams`.
    TeamId(u8);
    /// A player slot in the lockstep session; indexes [`crate::TickInput::players`].
    PlayerId(u8);
    /// Index into the material table. `MaterialId::AIR` (0) is empty space.
    MaterialId(u8);
    /// Index into the immutable scheme table for the match.
    SchemeId(u32);
    /// Index into the id-sorted salvage table: a crafting material (ADR 0005). Not a
    /// terrain [`MaterialId`].
    SalvageId(u16);
    /// Index into the id-sorted recipe table (ADR 0005).
    RecipeId(u16);
}

impl MaterialId {
    /// Empty space.
    pub const AIR: MaterialId = MaterialId(0);

    /// `true` for empty space. (Non-air is not necessarily solid: water is a material.)
    pub const fn is_air(self) -> bool {
        self.0 == 0
    }
}
