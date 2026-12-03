//! Texture atlas metadata (CLAUDE.md §21, asset pipeline).
//!
//! Written by `cargo xtask assets` next to the packed PNG as RON, read by `tt-render`.
//! Presentation-only: nothing here is part of the simulation or the wire protocol.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Format version of [`Atlas`]; bump when its shape changes.
pub const ATLAS_FORMAT: u32 = 1;

/// A packed texture atlas: one image plus named regions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Atlas {
    /// [`ATLAS_FORMAT`] at write time.
    pub format: u32,
    /// Image file name, relative to the metadata file.
    pub image: String,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Regions by name (`"worm/walk/0"`, `"grassland/fill"`), sorted for stable output.
    pub regions: BTreeMap<String, AtlasRegion>,
    /// Frame sequences by name (`"worm/walk"`).
    pub animations: BTreeMap<String, Animation>,
}

/// One rectangle in an [`Atlas`]. Padding/extrusion around it is not included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasRegion {
    /// Left edge, px.
    pub x: u32,
    /// Top edge, px.
    pub y: u32,
    /// Width, px.
    pub w: u32,
    /// Height, px.
    pub h: u32,
    /// Anchor point relative to the region's top-left, px (e.g. a worm's feet).
    pub pivot: [i32; 2],
    /// Drawn in neutral greys/whites meant to be multiplied by a team colour.
    pub tint: bool,
    /// Seamlessly tileable; the border is extruded by wrapping, so sample with `fract`.
    pub tile: bool,
    /// Texels per world px (#438): high-resolution art is drawn at its pixel size over
    /// this. 1 when absent.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: u32,
}

fn one() -> u32 {
    1
}

fn is_one(v: &u32) -> bool {
    *v == 1
}

/// A named frame sequence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Animation {
    /// Region names in playback order.
    pub frames: Vec<String>,
    /// Display time per frame, milliseconds.
    pub frame_ms: u32,
    /// Loop (true) or hold the last frame (false).
    pub looping: bool,
}

impl Atlas {
    /// Check every region lies inside the image and every animation frame exists.
    pub fn validate(&self) -> Result<(), String> {
        for (name, r) in &self.regions {
            if r.w == 0
                || r.h == 0
                || r.scale == 0
                || r.x + r.w > self.width
                || r.y + r.h > self.height
            {
                return Err(alloc::format!("region {name:?} outside the image"));
            }
        }
        for (name, a) in &self.animations {
            if a.frames.is_empty() {
                return Err(alloc::format!("animation {name:?} has no frames"));
            }
            if let Some(f) = a.frames.iter().find(|f| !self.regions.contains_key(*f)) {
                return Err(alloc::format!(
                    "animation {name:?} references missing {f:?}"
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn sample() -> Atlas {
        let mut regions = BTreeMap::new();
        regions.insert(
            "a".to_string(),
            AtlasRegion {
                x: 0,
                y: 0,
                w: 4,
                h: 4,
                pivot: [2, 4],
                tint: true,
                tile: false,
                scale: 1,
            },
        );
        let mut animations = BTreeMap::new();
        animations.insert(
            "anim".to_string(),
            Animation {
                frames: vec!["a".to_string()],
                frame_ms: 100,
                looping: true,
            },
        );
        Atlas {
            format: ATLAS_FORMAT,
            image: "x.png".to_string(),
            width: 8,
            height: 8,
            regions,
            animations,
        }
    }

    #[test]
    fn validate_catches_bad_regions_and_frames() {
        let mut a = sample();
        assert_eq!(a.validate(), Ok(()));
        a.regions.get_mut("a").expect("a").x = 6;
        assert!(a.validate().is_err());
        let mut a = sample();
        a.animations.get_mut("anim").expect("anim").frames[0] = "b".to_string();
        assert!(a.validate().is_err());
    }

    #[test]
    fn json_roundtrip_is_camel_case() {
        let a = sample();
        let s = serde_json::to_string(&a).expect("ser");
        assert!(s.contains("\"frameMs\""));
        assert_eq!(serde_json::from_str::<Atlas>(&s).expect("de"), a);
    }
}
