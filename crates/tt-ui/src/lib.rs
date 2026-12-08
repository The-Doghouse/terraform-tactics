//! HUD overlays, menus, scheme editor, egui integration.
//!
//! - [`hud`] — in-match overlays (§11.2) laid out into a `tt_render::hud::HudBatch`.
//! - [`input`] — rebindable keyboard → `PlayerInput` mapping, `settings.ron`, local echo.
//! - [`menu`] — egui main menu, match setup, lobby and settings screens (§11.1).
//! - [`map_editor`] — the map editor: generate, paint, import, validate, save (§11.1).
//! - [`scheme_editor`] — the scheme editor (§11.5), validated by the shared validator.
//! - [`storage`] — the player's files: `~/.terraform-tactics/` natively, `localStorage` in
//!   the browser (#370).
//! - [`weapon_grid`] — Tab weapon grid, hotbar digits and Q/E cycling (§11.2–11.3).
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod controls;
pub mod deal;
pub mod hud;
pub mod i18n;
pub mod input;
pub mod map_editor;
pub mod map_preview;
pub mod menu;
pub mod modifiers;
pub mod scheme_editor;
pub mod storage;
pub mod tutorial;
pub mod weapon_grid;
pub mod weapon_wheel;
