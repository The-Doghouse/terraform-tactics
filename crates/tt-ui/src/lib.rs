//! HUD overlays, menus, scheme editor, egui integration.
//!
//! - [`hud`] — in-match overlays (§11.2) laid out into a `tt_render::hud::HudBatch`.
//! - [`input`] — rebindable keyboard → `PlayerInput` mapping, `settings.ron`, local echo.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod hud;
pub mod input;
