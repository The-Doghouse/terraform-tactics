//! Headless host: lockstep authority and OpenAPI service.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_ai as _;
use tt_content as _;
use tt_mapgen as _;
use tt_net as _;
use tt_proto as _;
use tt_replay as _;
use tt_sim as _;
