//! HUD overlays, menus, scheme editor, egui integration.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_content as _;
use tt_proto as _;
use tt_render as _;
use tt_sim as _;
