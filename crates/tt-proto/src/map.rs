//! Map generation parameters (CLAUDE.md §6).

use alloc::collections::BTreeMap;
use alloc::string::String;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

/// Map generator identifier, e.g. `"classic_hills"`, `"cavern"` (§6.1).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MapTypeId(pub String);

/// Theme identifier, e.g. `"arctic"` (§6.4). Independent of the map type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThemeId(pub String);

/// Map dimensions. Presets are multiples of the 128-px terrain chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum MapSize {
    /// 2048 × 768.
    Small,
    /// 3072 × 1024.
    Medium,
    /// 4096 × 1536.
    Large,
    /// 6144 × 2048.
    Huge,
    /// Explicit size in pixels (validated against the 8192 × 2400 maximum by mapgen).
    Custom {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
}

impl MapSize {
    /// Maximum supported dimensions (§5.1).
    pub const MAX: (u32, u32) = (8192, 2400);

    /// `(width, height)` in pixels.
    pub const fn dims(self) -> (u32, u32) {
        match self {
            MapSize::Small => (2048, 768),
            MapSize::Medium => (3072, 1024),
            MapSize::Large => (4096, 1536),
            MapSize::Huge => (6144, 2048),
            MapSize::Custom { width, height } => (width, height),
        }
    }
}

/// A generator-specific parameter value (driven by each generator's `params_schema`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParamValue {
    /// Integer.
    Int(i64),
    /// Fixed-point number (raw `i64` on the wire).
    Fx(Fx),
    /// Boolean.
    Bool(bool),
    /// String (e.g. a path for the `imported` type).
    Text(String),
}

/// Everything needed to generate a map deterministically (§6).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapParams {
    /// Generator.
    pub map_type: MapTypeId,
    /// Visual/material theme.
    pub theme: ThemeId,
    /// Dimensions.
    pub size: MapSize,
    /// Generation seed.
    pub seed: u64,
    /// Water level as a fraction of map height from the bottom, `[0, 1]`.
    pub water_level: Fx,
    /// Closed cavern (indestructible roof/border) instead of open sky.
    pub cavern: bool,
    /// Density of placed objects (mines, barrels), `[0, 1]`.
    pub object_density: Fx,
    /// Number of bridges to place where the generator supports them.
    pub bridges: u8,
    /// Generator-specific parameters, ordered by key (deterministic).
    pub custom: BTreeMap<String, ParamValue>,
}
