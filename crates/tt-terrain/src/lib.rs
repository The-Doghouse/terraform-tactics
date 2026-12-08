//! Material grid, destruction and collision queries (CLAUDE.md §5).
//!
//! # Layout
//! The map is a grid of 1-byte [`MaterialId`]s stored **tiled**: each 128×128 [chunk](CHUNK)
//! is 16 KiB of contiguous memory (row-major inside the chunk). Uploading a chunk to the GPU
//! is a straight copy of [`Terrain::chunk_pixels`], and carves stay cache-local.
//!
//! Each chunk carries [`ChunkMeta`]: a `revision` counter bumped on every change (renderers
//! remember the last revision they uploaded; nothing outside the sim ever clears a flag), a
//! non-air pixel count for empty/full early-outs, and a coarse occupancy mask (one bit per
//! 8×8 cell) that lets queries skip empty space 64 pixels at a time.
//!
//! # Debris
//! [`Terrain::detach_islands`] turns components that lost support after an edit into
//! [`FallingDebris`] bodies; [`Terrain::step_debris`] drops them and merges them back on
//! landing. See the `debris` module docs for the anchoring rules and cost bounds.
//!
//! # Determinism
//! Everything is integer-exact. Positions passed as [`Fx`] are converted with `floor`.
//! [`Terrain::state_hash`] folds per-chunk hashes, refreshed once per tick in
//! [`Terrain::finish_tick`], so checksumming never walks the whole grid.
//!
//! # Coordinates
//! `x` right, `y` **down**, pixel `(x, y)` covers `[x, x+1) × [y, y+1)`. Out-of-bounds pixels
//! are air, except on sides flagged in [`BorderFlags`], which read as indestructible solid.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

extern crate alloc;

mod carve;
mod debris;
mod grains;
mod grid;
mod mask;
mod material;
mod query;

pub use carve::{AffectedRegion, Mask, PaintMode};
pub use debris::{DebrisConfig, DebrisImpact, DebrisStepReport, DetachReport, FallingDebris};
pub use grains::{GrainStep, FALL as GRAIN_FALL};
pub use grid::{BorderFlags, ChunkMeta, Terrain, CHUNK, CHUNK_PIXELS};
pub use mask::{MapAsset, MapAssets, MaterialMask};
pub use material::{materials, Material, MaterialFlags, MaterialTable};
pub use query::{Normal, RayHit, SweepHit, NORMAL_DIRECTIONS};

pub use tt_fixed::{Fx, Vec2Fx};
pub use tt_proto::{IVec2, MaterialId};
