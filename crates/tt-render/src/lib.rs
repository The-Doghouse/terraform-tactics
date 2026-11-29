//! wgpu renderer: passes, pipelines, sprite and particle batching.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![deny(unsafe_code)]
#![warn(missing_docs)]

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_fixed as _;
use tt_proto as _;
use tt_sim as _;
use tt_terrain as _;
