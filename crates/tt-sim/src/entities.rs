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
    /// Ammo per `WeaponId` (`None` = infinite). Sized on first use from content.
    pub ammo: Vec<Option<u32>>,
    /// Utility crate boons saved for this team's next turn (#365).
    pub boons: Vec<tt_proto::Boon>,
    /// The team's fuse setting, seconds (0 = each weapon's default), kept from turn to
    /// turn and weapon to weapon, as in Worms (#491).
    pub fuse_seconds: u8,
    /// The team's bounce setting for bouncing weapons: low keeps them near where they land
    /// (#491).
    pub low_bounce: bool,
    /// The team's girder angle, in steps of 22.5° up from level (0–7, #498).
    pub girder_step: u8,
    /// Salvage held, by `SalvageId` (ADR 0005), each at most `crafting::POUCH_MAX`.
    pub salvage: alloc::vec::Vec<u16>,
    /// A crafted weapon mod waiting for the team's next projectile shot (#693).
    #[serde(default)]
    pub weapon_mod: Option<tt_content::craft::WeaponMod>,
    /// The team's dealt leader (#715), if leaders are on.
    #[serde(default)]
    pub leader: Option<crate::leaders::Leader>,
    /// The team's moles that have died, oldest first (a Revive brings back the last).
    #[serde(default)]
    pub fallen: Vec<WormId>,
    /// Weapons the team drafted (#716), one entry per pick: a round each on top of the
    /// scheme's ammo.
    #[serde(default)]
    pub drafted: Vec<tt_proto::WeaponId>,
}

impl Team {
    /// Team `index` (also its palette entry), played by `player`, with no worms yet.
    pub fn new(index: u8, player: PlayerId) -> Team {
        Team {
            id: TeamId(index),
            palette_index: index,
            player,
            next_worm: 0,
            surrendered: false,
            worms: Vec::new(),
            ammo: Vec::new(),
            boons: Vec::new(),
            fuse_seconds: 0,
            low_bounce: false,
            girder_step: 0,
            salvage: alloc::vec::Vec::new(),
            weapon_mod: None,
            leader: None,
            fallen: Vec::new(),
            drafted: Vec::new(),
        }
    }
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
    /// Crosshair angle, degrees: 0 = level with the facing direction, +90 = straight up.
    pub aim: Fx,
    /// Poison damage taken at the start of every turn, HP (0 = healthy; `Heal` cures).
    pub poison: Fx,
    /// Own turns still to skip while frozen (0 = not frozen).
    pub frozen_turns: u32,
    /// Team shield (#363): own team's turns it still lasts (0 = unshielded).
    pub shield_turns: u32,
    /// Damage multiplier while shielded (`EffectSpec::Shield::factor`).
    pub shield_factor: Fx,
    /// Out of health but still in the world until the turn's reckoning (#519): what did it.
    /// A doomed mole can be thrown, pushed and drowned, takes no more damage and plays no
    /// turns; [`crate::reckoning`] blows it up when the turn is over.
    #[serde(default)]
    pub doom: Option<tt_proto::DamageSource>,
    /// Its death waits for the reckoning (`misc.deferredDeath`; set at spawn).
    #[serde(default)]
    pub defer_death: bool,
    /// Ticks before falling terrain can crush it again (#520, [`crate::crush`]).
    #[serde(default)]
    pub crush_cd: u8,
    /// On a scout leader's team (#715): walks half again as fast and takes no fall damage.
    #[serde(default)]
    pub fleet: bool,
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
            aim: Fx::ZERO,
            poison: Fx::ZERO,
            frozen_turns: 0,
            shield_turns: 0,
            shield_factor: Fx::ONE,
            doom: None,
            defer_death: false,
            crush_cd: 0,
            fleet: false,
        }
    }

    /// Still in the game: neither dead nor doomed (#519). Turns, team survival, targets,
    /// heals and pickups go by this.
    pub fn is_alive(&self) -> bool {
        self.motion.mode != crate::worm::MovementMode::Dead && self.doom.is_none()
    }

    /// Physically in the world, doomed or not (#519): what blasts throw, projectiles hit,
    /// mines sense and ropes knock.
    pub fn is_present(&self) -> bool {
        self.motion.mode != crate::worm::MovementMode::Dead
    }
}

/// A projectile in flight (§4.5). Simulated by [`crate::projectile`].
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
    /// Worm that fired it (briefly immune; credited for damage).
    pub owner: Option<WormId>,
    /// Ticks until it detonates, for timed weapons.
    pub fuse_ticks: Option<u32>,
    /// Terrain/worm bounces so far.
    pub bounces: u32,
    /// Stuck to a surface (`Stick`); waits for its fuse.
    pub stuck: bool,
    /// Came to rest on the ground after bouncing; waits for its fuse.
    pub resting: bool,
    /// `Dig` impact: tunnel length carved so far, once it has hit terrain.
    pub dug: Option<Fx>,
    /// `Pierce` impact: worms passed through so far.
    pub pierced: u32,
    /// Last worm passed through (ignored for contact until it is clear of it).
    pub last_hit: Option<WormId>,
    /// Homing target (the turn's cursor target when it was fired), px.
    pub target: Option<Vec2Fx>,
    /// Put down by a `Placed` launch (dynamite, mines): while its fuse burns it does not
    /// hold the turn's Flight, so the placer can retreat (#141).
    pub placed: bool,
    /// Dropped by an environmental event (meteors), not by anyone's shot: it never holds a
    /// turn, or a shower that lasts until the turn ends would hold it forever (#167).
    pub weather: bool,
    /// A walking bomb's state (`ImpactBehaviour::Walk`, #490), from its first landing or
    /// launch into flight.
    pub walker: Option<Walker>,
    /// Thrown on low bounce (#491): a `Bounce` impact keeps [`LOW_BOUNCE`] of its
    /// restitution.
    pub low_bounce: bool,
}

/// Share of a bouncing weapon's restitution kept on low bounce (#491).
pub const LOW_BOUNCE: Fx = Fx::from_raw((1i64 << 32) / 3);

/// A walking bomb (#490): see `ImpactBehaviour::Walk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Walker {
    /// Walking direction, −1 or 1.
    pub dir: i8,
    /// On the ground, walking (else falling or hopping).
    pub grounded: bool,
    /// Hops in a row at about the same place; three turn it round.
    pub blocked: u8,
    /// Where it last hopped, px.
    pub hop_x: Fx,
    /// Ticks flown, while in steered flight.
    pub flight: Option<u32>,
    /// Has been launched into flight (a second FIRE then sets it off).
    pub flew: bool,
}

impl Walker {
    /// A walker heading `dir`.
    pub fn new(dir: i8) -> Walker {
        Walker {
            dir,
            grounded: false,
            blocked: 0,
            hop_x: Fx::ZERO,
            flight: None,
            flew: false,
        }
    }
}

impl Projectile {
    /// A fresh projectile with no owner and no fuse.
    pub fn new(weapon: WeaponId, pos: Vec2Fx, vel: Vec2Fx) -> Projectile {
        Projectile {
            weapon,
            pos,
            vel,
            age_ticks: 0,
            owner: None,
            fuse_ticks: None,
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
        }
    }
}
