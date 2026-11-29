//! The deterministic simulation. Pure: no I/O, no clock, no GPU.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

extern crate alloc;

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_content as _;
use tt_fixed as _;
use tt_mapgen as _;
use tt_proto as _;
use tt_rng as _;
use tt_terrain as _;
