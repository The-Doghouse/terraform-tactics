//! wgpu renderer (CLAUDE.md §10).
//!
//! `tt-render` owns zero game logic (§10.3): it draws snapshots and reacts to `SimEvent`s.
//! Cosmetic randomness (shake, particles) uses its own presentation RNG, never the sim's.
//!
//! - [`Gpu`] — instance/adapter/device/queue with backend fallback.
//! - [`Renderer`] — the frame graph (§10.2): fixed pass order, HDR `Rgba16Float` scene
//!   target, hue-preserving filmic tonemap to the output, per-pass GPU timings ([`Renderer::timings`]).
//! - [`background`] — sky gradient, sun and instanced procedural parallax layers per theme.
//! - [`hud`] — screen-space HUD batcher: rects, icons, SDF text, one draw in the UI pass.
//! - [`motes`] — weather motes drifting with the wind, behind and before the terrain (#440).
//! - [`lighting`] — explosion/muzzle point lights from `SimEvent`s, one additive draw.
//! - [`post`] — dual-filter bloom + chromatic-aberration pulse ([`post::PostParams`]).
//! - [`rig`] — the mole rig: parts posed continuously by gait, springs and pose (#442).
//! - [`scene`] — entity sprites (instanced, one draw per layer), worm animation, GPU particles.
//! - [`tracers`] — hitscan rays and beams as tracers, by weapon (#511).
//! - [`atlas`] — sprite atlases from `cargo xtask assets`, with a built-in fallback.
//! - [`terrain`] — the terrain pass: material ids + edge SDF → procedural crust/fill look.
//! - [`camera`] — camera data and the follow/zoom/shake controller (§10.4).
//! - [`capture`] — headless render-to-PNG for visual checks without a window.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod atlas;
pub mod background;
pub mod blasts;
pub mod camera;
pub mod capture;
pub mod debris;
pub mod decor;
mod font_metrics;
mod frame;
mod gpu;
pub mod hud;
pub mod lighting;
pub mod motes;
pub mod pixel8;
pub mod post;
pub mod rig;
pub mod rooms;
pub mod scars;
pub mod scene;
pub mod style;
pub mod terrain;
pub mod terrain_sdf;
mod timing;
pub mod tracers;
mod uniforms;
pub mod vehicle_rig;
pub mod waves;

pub use background::{BackgroundTheme, LayerShape, ParallaxLayer};
pub use frame::{FrameParams, PassId, Quality, Renderer, HDR_FORMAT};
pub use gpu::{Gpu, GpuError};
pub use timing::PassTiming;
pub use uniforms::UniformRing;

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_fixed as _;
