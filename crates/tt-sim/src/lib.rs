//! The deterministic simulation. Pure: no I/O, no clock, no GPU (CLAUDE.md §3, §4).
//!
//! The golden rule: [`World::step`] is a pure function of `(state, input, content)`. It reads
//! no clock, no OS randomness, no files, and allocates nothing whose count depends on pointer
//! values. Everything that influences the future lives in [`World`] and therefore in
//! [`World::checksum`].
//!
//! - [`arena::Arena`] — generational entity storage, iterated in index order.
//! - [`checksum`] — canonical encoding (postcard) streamed into FNV-1a-128.
//! - [`rng_domains`] — sub-stream domain constants for [`tt_rng::Pcg64::stream`].
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

extern crate alloc;

pub mod arena;
pub mod checksum;
pub mod entities;
pub mod rng_domains;
mod world;

pub use tt_content::Content;
pub use world::{Diagnostics, EventQueue, World, CHECKSUM_INTERVAL, TICK, TICKS_PER_SECOND};

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_mapgen as _;
use tt_terrain as _;
