//! Per-tick player input: the only thing lockstep peers exchange (CLAUDE.md §12.1).

use crate::ids::{PlayerId, RecipeId, WeaponId, WormId};
use crate::IVec2;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    /// Buttons **held** this tick. The sim derives press/release edges and double-taps
    /// (high jump = Jump again while crouching) by comparing with the previous tick's input, which it
    /// keeps in state, so input stays canonical and tiny.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct Buttons: u16 {
        /// Walk left / move cursor left.
        const LEFT      = 1 << 0;
        /// Walk right / move cursor right.
        const RIGHT     = 1 << 1;
        /// Aim up / move cursor up.
        const UP        = 1 << 2;
        /// Aim down / move cursor down.
        const DOWN      = 1 << 3;
        /// Precision modifier (careful step, fine aim).
        const FINE      = 1 << 4;
        /// Jump (again while crouching: high jump).
        const JUMP      = 1 << 5;
        /// Back-jump.
        const BACK_JUMP = 1 << 6;
        /// Fire: hold to charge, release to fire; tap for fixed-power weapons.
        const FIRE      = 1 << 7;
        /// Cursor-targeting modifier (arrows move the cursor while held; §11.4).
        const CURSOR    = 1 << 8;
        /// Vehicle controls (W/A/S/D when riding).
        const V_UP      = 1 << 9;
        /// Vehicle: down.
        const V_DOWN    = 1 << 10;
        /// Vehicle: left.
        const V_LEFT    = 1 << 11;
        /// Vehicle: right.
        const V_RIGHT   = 1 << 12;
    }
}

/// Aim angle quantized to 1/100 degree, `-18000..=18000` (0 = facing direction, +up).
/// Used for absolute aim from gamepads and AI; keyboard aim uses `UP`/`DOWN`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AimAngle(pub i16);

/// A discrete action. At most one per player per tick.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum Command {
    /// Select a weapon for the active worm.
    SelectWeapon {
        /// The weapon.
        weapon: WeaponId,
    },
    /// Set the fuse of a timed weapon, in seconds (1–5).
    SetFuse {
        /// Fuse seconds.
        seconds: u8,
    },
    /// Cycle the weapon's ammo/bounce variant where applicable (R).
    CycleVariant,
    /// Set an absolute aim angle.
    SetAim {
        /// Angle.
        angle: AimAngle,
    },
    /// Place/confirm the targeting cursor (air strikes, teleport, girders).
    Target {
        /// World pixel position.
        at: IVec2,
    },
    /// Enter or exit a vehicle (E).
    ToggleVehicle,
    /// Choose which worm to play (only when the scheme allows manual selection).
    SelectWorm {
        /// The worm.
        worm: WormId,
    },
    /// Place a worm during manual placement.
    PlaceWorm {
        /// World pixel position.
        at: IVec2,
    },
    /// End the turn without firing.
    SkipTurn,
    /// Surrender the team (UI requires a confirmation before sending this).
    Surrender,
    /// Debug: carve a crater (Phase 1 demo). Ignored unless the scheme enables debug input.
    DebugCarve {
        /// Centre in world pixels.
        at: IVec2,
        /// Radius in pixels.
        radius: u16,
    },
    /// Craft a recipe from the team's salvage (ADR 0005): instant, not a shot. Ignored at
    /// no cost when it isn't allowed (`World::recipe_status` says why).
    Craft {
        /// The recipe.
        recipe: RecipeId,
    },
}

/// One player's input for one tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerInput {
    /// Buttons held this tick.
    pub buttons: Buttons,
    /// Optional discrete action.
    pub command: Option<Command>,
}

impl PlayerInput {
    /// No buttons, no command — what idle players send every tick.
    pub const EMPTY: PlayerInput = PlayerInput {
        buttons: Buttons::empty(),
        command: None,
    };

    /// `true` if this carries nothing (coalescable by the host).
    pub fn is_empty(&self) -> bool {
        self.buttons.is_empty() && self.command.is_none()
    }
}

/// Every player's input for one tick, indexed by [`PlayerId`]. All slots are always present
/// (idle players send [`PlayerInput::EMPTY`]), so there is no ordering ambiguity between peers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickInput {
    /// The tick this input applies to.
    pub tick: u64,
    /// `players[p.0]` is player `p`'s input.
    pub players: Vec<PlayerInput>,
}

impl TickInput {
    /// All-empty input for `player_count` players.
    pub fn empty(tick: u64, player_count: usize) -> TickInput {
        TickInput {
            tick,
            players: alloc::vec![PlayerInput::EMPTY; player_count],
        }
    }

    /// Input for `player`, or empty if the slot doesn't exist.
    pub fn get(&self, player: PlayerId) -> &PlayerInput {
        self.players
            .get(player.0 as usize)
            .unwrap_or(&PlayerInput::EMPTY)
    }
}
