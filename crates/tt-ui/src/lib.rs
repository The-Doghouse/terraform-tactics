//! HUD overlays, menus, scheme editor, egui integration.
//!
//! - [`input`] — rebindable keyboard → `PlayerInput` mapping, `settings.ron`, local echo.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod input;

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_render as _;
use tt_sim as _;
