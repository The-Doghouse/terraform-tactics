//! The deterministic simulation. Pure: no I/O, no clock, no GPU (CLAUDE.md §3, §4).
//!
//! The golden rule: [`World::step`] is a pure function of `(state, input, content)`. It reads
//! no clock, no OS randomness, no files, and allocates nothing whose count depends on pointer
//! values. Everything that influences the future lives in [`World`] and therefore in
//! [`World::checksum`].
//!
//! - [`arena::Arena`] — generational entity storage, iterated in index order.
//! - [`checksum`] — canonical encoding (postcard) streamed into FNV-1a-128.
//! - [`firing`] — aiming, charging and firing weapons (one arm per launch kind).
//! - [`effects`] — the effect walker: one handler per `EffectSpec` (§7.2).
//! - [`projectile`] — projectiles, impacts and explosions (§4.5).
//! - [`objects`] — proximity mines and oil barrels (§9.3).
//! - [`crates`] — crate drops, parachutes and pickups (§9.1).
//! - [`fires`] — `Burn` flames as deterministic entities.
//! - [`liquid`] — lava/water pixels: a budgeted, deterministic cellular automaton.
//! - [`environment`] — environmental events: scheduling, telegraphing, effects (§8).
//! - [`turn`] — the turn state machine (§4.3) and match setup.
//! - [`wind`] — per-turn wind with drift (§8.1).
//! - [`worm`] — the worm character controller (§4.4).
//! - [`rng_domains`] — sub-stream domain constants for [`tt_rng::Pcg64::stream`].
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

extern crate alloc;

pub mod arena;
mod body;
pub mod checksum;
pub mod crafting;
pub mod crates;
pub mod crush;
pub mod devices;
pub mod draft;
pub mod effects;
pub mod elements;
pub mod entities;
pub mod environment;
pub mod fires;
pub mod firing;
pub mod flora;
pub mod hazards;
pub mod leaders;
pub mod liquid;
pub mod objects;
pub mod pipes;
pub mod projectile;
pub mod reckoning;
pub mod rng_domains;
pub mod sudden_death;
pub mod turn;
pub mod vehicles;
pub mod vents;
pub mod wind;
mod world;
pub mod worm;

pub use tt_content::Content;
pub use tt_mapgen::Requirements as MapRequirements;
pub use world::{
    ActiveWorm, Diagnostics, EventQueue, Rules, World, WormSelect, CHECKSUM_INTERVAL,
    MAX_DEBUG_CARVE_RADIUS, TICK, TICKS_PER_SECOND,
};
