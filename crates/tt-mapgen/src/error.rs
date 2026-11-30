//! Map generation errors.

use alloc::string::String;
use core::fmt;
use tt_fixed::Fx;

/// Why one generation attempt was rejected by validation (§6.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// Fraction of non-air pixels outside the allowed band.
    SolidFraction(Fx),
    /// Not enough valid spawn points.
    TooFewSpawnPoints {
        /// Spawn points found.
        found: u32,
        /// Spawn points required.
        required: u32,
    },
    /// Too few spawn points share one reachable area ([`crate::ReachField`]).
    Unreachable(Fx),
}

/// A request that cannot produce a map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapGenError {
    /// No generator registered under this id.
    UnknownMapType(String),
    /// Width/height outside the supported range.
    InvalidSize {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// A common [`tt_proto::MapParams`] field or a generator parameter is invalid.
    InvalidParam {
        /// Field or parameter key.
        key: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A `custom` key the generator does not define.
    UnknownParam(String),
    /// The `imported` type's `map` parameter names no loaded map asset.
    UnknownMap(String),
    /// Every attempt (including the `classic_hills` fallback) failed validation.
    Unplayable {
        /// Attempts made.
        attempts: u32,
        /// Rejection of the last attempt.
        last: Rejection,
    },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rejection::SolidFraction(v) => write!(f, "solid fraction {v} outside [0.12, 0.75]"),
            Rejection::TooFewSpawnPoints { found, required } => {
                write!(f, "{found} spawn points, {required} required")
            }
            Rejection::Unreachable(share) => {
                write!(f, "only {share} of spawn points share a reachable area")
            }
        }
    }
}

impl fmt::Display for MapGenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MapGenError::UnknownMapType(t) => write!(f, "unknown map type `{t}`"),
            MapGenError::InvalidSize { width, height } => {
                write!(f, "invalid map size {width}×{height}")
            }
            MapGenError::InvalidParam { key, reason } => write!(f, "`{key}`: {reason}"),
            MapGenError::UnknownParam(k) => write!(f, "unknown parameter `{k}`"),
            MapGenError::UnknownMap(m) => write!(f, "no imported map named `{m}`"),
            MapGenError::Unplayable { attempts, last } => {
                write!(f, "no playable map after {attempts} attempts: {last}")
            }
        }
    }
}

impl core::error::Error for MapGenError {}
