//! Load/validate/index RON content into sim-ready tables.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_fixed as _;
use tt_proto as _;
use tt_terrain as _;

/// Immutable, sim-ready content for one match: resolved weapon/vehicle/material/scheme
/// tables. Passed to `World::step` by reference (CLAUDE.md §4.2).
///
/// Placeholder introduced by #5 so `tt-sim` has a stable signature; #16 fills in the tables,
/// loading, and the real content hash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    /// Hash of all loaded content, folded into the match seed so peers with different
    /// content desync immediately and loudly (§4.2).
    pub hash: u128,
}
