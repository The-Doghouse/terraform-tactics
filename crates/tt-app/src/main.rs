//! The game binary: winit loop, wiring, host-and-play.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_audio as _;
use tt_content as _;
use tt_mapgen as _;
use tt_net as _;
use tt_proto as _;
use tt_render as _;
use tt_replay as _;
use tt_server as _;
use tt_sim as _;
use tt_ui as _;

fn main() {
    println!("Terraform Tactics — scaffold build");
}
